//! Source preparation with oxc: parses a file, strips TypeScript, lowers ES modules to CommonJS and
//! syntax QuickJS lacks, and collects what the file imports.
//!
//! oxc parses and transforms but has no CommonJS output, so `lower_module` does that step: it turns
//! imports into property reads on the required module and exports into getters, which keeps the live
//! bindings of ES modules. Edits never add lines, so stack traces keep their line numbers.

use oxc::{
    allocator::Allocator,
    ast::ast::*,
    ast_visit::{Visit, walk},
    codegen::Codegen,
    parser::{ParseOptions, Parser},
    semantic::{ScopeFlags, Scoping, SemanticBuilder, SymbolId},
    span::{GetSpan, SourceType, Span},
    transformer::{HelperLoaderMode, Module, TransformOptions, Transformer},
};
use std::{collections::HashMap, path::Path};

/// Newest syntax the embedded QuickJS runs as is.
const TARGET: &str = "es2023";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Require,
    /// `import` declarations and `import()`.
    Import,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub specifier: String,
    pub kind: ImportKind,
    /// Inside a function, `try` or branch, so loading the file doesn't always need it.
    pub conditional: bool,
    /// Inside a `try` block: the author expects it may be missing.
    pub guarded: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Compiled {
    pub code: String,
    /// Was an ES module; `import` of it reads its exports directly.
    pub esm: bool,
    pub typescript: bool,
    pub imports: Vec<Import>,
    /// Names read from the `electron` module.
    pub electron: Vec<String>,
}

/// `module` is the `"type": "module"` flag of the nearest package.json; `None` when undeclared.
pub fn compile(path: &Path, source: String, module: Option<bool>) -> Result<Compiled, String> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("js");
    let source_type = match extension {
        "mjs" => SourceType::mjs(),
        "cjs" => SourceType::cjs(),
        "ts" => SourceType::ts(),
        "mts" => SourceType::ts().with_module(true),
        "cts" => SourceType::ts(),
        "tsx" => SourceType::tsx(),
        "jsx" => SourceType::jsx(),
        _ if module == Some(true) => SourceType::mjs(),
        // Plugins built for bundlers ship ES syntax without declaring it.
        _ => SourceType::unambiguous(),
    };
    let typescript = matches!(extension, "ts" | "mts" | "cts" | "tsx");
    let result = match process(path, &source, source_type) {
        // Sloppy scripts that only parse outside module mode, e.g. using `with` or `await` as a name.
        Err(error) if !typescript && extension != "mjs" => {
            process(path, &source, SourceType::cjs()).map_err(|_| error)
        }
        result => result,
    };
    result.map(|(mut compiled, code)| {
        compiled.code = code.unwrap_or(source);
        compiled
    })
}

/// The code comes separately, and is `None` when the source can run as it is.
fn process(
    path: &Path,
    source: &str,
    source_type: SourceType,
) -> Result<(Compiled, Option<String>), String> {
    let allocator = Allocator::default();
    let mut program = parse(&allocator, path, source, source_type)?;
    let mut facts = Facts::default();
    facts.visit_program(&program);
    let mut compiled = Compiled {
        code: String::new(),
        esm: program.body.iter().any(Statement::is_module_declaration)
            || (source_type.is_module() && !source_type.is_typescript()),
        typescript: source_type.is_typescript(),
        imports: Vec::new(),
        electron: Vec::new(),
    };

    let transformed = if source_type.is_typescript() || source_type.is_jsx() || facts.too_new {
        let scoping = SemanticBuilder::new()
            .with_excess_capacity(2.0)
            .with_enum_eval(true)
            .build(&program)
            .semantic
            .into_scoping();
        let mut options = TransformOptions::from_target(TARGET)?;
        options.decorator.legacy = true;
        options.env.module = Module::CommonJS;
        options.helper_loader.mode = HelperLoaderMode::External;
        let result =
            Transformer::new(&allocator, path, &options).build_with_scoping(scoping, &mut program);
        if let Some(error) = result.diagnostics.iter().next() {
            return Err(describe(path, source, error));
        }
        Some(Codegen::new().build(&program).code)
    } else {
        None
    };

    // Type-only imports are gone now, so collect dependencies from the final code.
    let (code, program) = match &transformed {
        Some(code) => {
            let source_type = if compiled.esm {
                SourceType::mjs()
            } else {
                SourceType::cjs()
            };
            let program = parse(&allocator, path, code, source_type)?;
            facts = Facts::default();
            facts.visit_program(&program);
            (code.as_str(), program)
        }
        None => (source, program),
    };
    if compiled.esm && facts.top_level_await {
        return Err(format!(
            "{}: top-level await is not supported in plugins",
            path.display()
        ));
    }
    let lowered = (compiled.esm || facts.module_syntax || program.hashbang.is_some())
        .then(|| lower_module(code, &program, compiled.esm));
    compiled.imports = facts.imports;
    compiled.electron = facts.electron;
    Ok((compiled, lowered.or(transformed)))
}

fn parse<'a>(
    allocator: &'a Allocator,
    path: &Path,
    source: &'a str,
    source_type: SourceType,
) -> Result<Program<'a>, String> {
    let result = Parser::new(allocator, source, source_type)
        .with_options(ParseOptions {
            allow_return_outside_function: true,
            ..ParseOptions::default()
        })
        .parse();
    match result.diagnostics.iter().next() {
        Some(error) => Err(describe(path, source, error)),
        None => Ok(result.program),
    }
}

fn describe(path: &Path, source: &str, error: &oxc::diagnostics::OxcDiagnostic) -> String {
    let offset = error
        .labels
        .iter()
        .next()
        .map_or(0, |label| label.offset() as usize);
    let line = source
        .bytes()
        .take(offset)
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    format!("{}:{line}: {}", path.display(), error.message)
}

#[derive(Default)]
struct Facts {
    imports: Vec<Import>,
    electron: Vec<String>,
    /// Variables holding the whole `electron` module.
    electron_names: Vec<String>,
    functions: usize,
    branches: usize,
    guards: usize,
    top_level_await: bool,
    too_new: bool,
    /// Has `import()` or `import.meta`, which even scripts need lowered.
    module_syntax: bool,
}

impl Facts {
    fn add(&mut self, specifier: &str, kind: ImportKind) {
        self.imports.push(Import {
            specifier: specifier.to_owned(),
            kind,
            conditional: self.functions + self.branches + self.guards > 0,
            guarded: self.guards > 0,
        });
    }
}

fn required<'a>(expression: &'a Expression<'_>) -> Option<&'a str> {
    let Expression::CallExpression(call) = expression.get_inner_expression() else {
        return None;
    };
    let Expression::Identifier(callee) = call.callee.get_inner_expression() else {
        return None;
    };
    match call.arguments.first() {
        Some(Argument::StringLiteral(literal)) if callee.name == "require" => Some(text(literal)),
        _ => None,
    }
}

impl<'a> Visit<'a> for Facts {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.functions += 1;
        walk::walk_function(self, it, flags);
        self.functions -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.functions += 1;
        walk::walk_arrow_function_expression(self, it);
        self.functions -= 1;
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        self.guards += 1;
        self.visit_block_statement(&it.block);
        self.guards -= 1;
        self.branches += 1;
        if let Some(handler) = &it.handler {
            self.visit_catch_clause(handler);
        }
        self.branches -= 1;
        if let Some(finalizer) = &it.finalizer {
            self.visit_block_statement(finalizer);
        }
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        self.branches += 1;
        walk::walk_if_statement(self, it);
        self.branches -= 1;
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        self.branches += 1;
        walk::walk_conditional_expression(self, it);
        self.branches -= 1;
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        self.visit_expression(&it.left);
        self.branches += 1;
        self.visit_expression(&it.right);
        self.branches -= 1;
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let (Expression::Identifier(callee), Some(Argument::StringLiteral(literal))) =
            (it.callee.get_inner_expression(), it.arguments.first())
            && callee.name == "require"
        {
            self.add(text(literal), ImportKind::Require);
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_import_meta(&mut self, _: &ImportMeta) {
        self.module_syntax = true;
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        self.module_syntax = true;
        if let Expression::StringLiteral(literal) = &it.source {
            self.add(text(literal), ImportKind::Import);
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        if it.import_kind.is_type() {
            return;
        }
        self.add(text(&it.source), ImportKind::Import);
        if text(&it.source) == "electron" {
            for specifier in it.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(it) => {
                        self.electron.push(it.imported.name().to_string());
                    }
                    other => self.electron_names.push(other.local().name.to_string()),
                }
            }
        }
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        if !it.export_kind.is_type() {
            self.add(text(&it.source), ImportKind::Import);
        }
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        if !it.export_kind.is_type() {
            self.add(text(&it.source), ImportKind::Import);
        }
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        if matches!(
            it.kind,
            VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
        ) {
            self.too_new = true;
            if it.kind == VariableDeclarationKind::AwaitUsing && self.functions == 0 {
                self.top_level_await = true;
            }
        }
        for declarator in &it.declarations {
            if declarator.init.as_ref().and_then(required) != Some("electron") {
                continue;
            }
            match &declarator.id {
                BindingPattern::BindingIdentifier(id) => {
                    self.electron_names.push(id.name.to_string());
                }
                BindingPattern::ObjectPattern(pattern) => {
                    for property in &pattern.properties {
                        if let Some(name) = property.key.static_name() {
                            self.electron
                                .push(name.as_str().unwrap_or_default().to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        walk::walk_variable_declaration(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let electron = match it.object.get_inner_expression() {
            Expression::Identifier(id) => self
                .electron_names
                .iter()
                .any(|name| *name == id.name.as_str()),
            object => required(object) == Some("electron"),
        };
        if electron {
            self.electron.push(it.property.name.to_string());
        }
        walk::walk_static_member_expression(self, it);
    }

    fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
        self.top_level_await |= self.functions == 0;
        walk::walk_await_expression(self, it);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.top_level_await |= it.r#await && self.functions == 0;
        walk::walk_for_of_statement(self, it);
    }

    fn visit_decorator(&mut self, it: &Decorator<'a>) {
        self.too_new = true;
        walk::walk_decorator(self, it);
    }
}

fn text<'a>(literal: &'a StringLiteral<'_>) -> &'a str {
    literal.value.as_str().unwrap_or_default()
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// Text replacements over the original source, applied in one pass.
#[derive(Default)]
struct Edits(Vec<(u32, u32, String)>);

impl Edits {
    fn replace(&mut self, start: u32, end: u32, text: impl Into<String>) {
        self.0.push((start, end, text.into()));
    }

    /// Blanks a statement but keeps its line breaks.
    fn remove(&mut self, source: &str, span: Span) {
        let text = &source[span.start as usize..span.end as usize];
        let lines = text.matches('\n').count();
        self.replace(span.start, span.end, "\n".repeat(lines));
    }

    fn apply(mut self, prefix: &str, source: &str) -> String {
        self.0.sort_by_key(|(start, end, _)| (*start, *end));
        let mut output = String::with_capacity(prefix.len() + source.len() + 64);
        output.push_str(prefix);
        let mut position = 0;
        for (start, end, text) in self.0 {
            output.push_str(&source[position..start as usize]);
            output.push_str(&text);
            position = end as usize;
        }
        output.push_str(&source[position..]);
        output
    }
}

fn lower_module(source: &str, program: &Program<'_>, esm: bool) -> String {
    let mut lowering = Lowering::default();
    if let Some(hashbang) = &program.hashbang {
        lowering.edits.remove(source, hashbang.span);
    }
    if !esm {
        lowering.visit_program(program);
        return lowering.edits.apply("", source);
    }

    let scoping = SemanticBuilder::new()
        .build(program)
        .semantic
        .into_scoping();
    let mut requires = String::new();
    let mut exports: Vec<(String, String)> = Vec::new();
    let mut count = 0;
    let mut require = |specifier: &str, before: &str, after: &str| {
        let name = format!("__kap_m{count}");
        count += 1;
        requires.push_str(&format!(
            "const {name} = {before}__kap.import({}){after};",
            quote(specifier)
        ));
        name
    };

    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(it) => {
                lowering.edits.remove(source, it.span);
                let module = require(text(&it.source), "", "");
                for specifier in it.specifiers.iter().flatten() {
                    let target = match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(it) => {
                            format!("{module}[{}]", quote(it.imported.name().as_str()))
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(_) => {
                            format!("{module}.default")
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => module.clone(),
                    };
                    if let Some(symbol) = specifier.local().symbol_id.get() {
                        lowering.imports.insert(symbol, target);
                    }
                }
            }
            Statement::ExportFromDeclaration(it) => {
                lowering.edits.remove(source, it.span);
                let module = require(text(&it.source), "", "");
                for specifier in &it.specifiers {
                    exports.push((
                        specifier.exported.name().to_string(),
                        format!("{module}[{}]", quote(specifier.local.name().as_str())),
                    ));
                }
            }
            Statement::ExportAllDeclaration(it) => {
                lowering.edits.remove(source, it.span);
                match &it.exported {
                    Some(name) => {
                        let module = require(text(&it.source), "", "");
                        exports.push((name.name().to_string(), module));
                    }
                    None => {
                        require(text(&it.source), "__kap.star(exports, ", ")");
                    }
                }
            }
            _ => {}
        }
    }

    lowering.scoping = Some(scoping);
    lowering.visit_program(program);

    for statement in &program.body {
        match statement {
            Statement::ExportDeclaration(it) => {
                lowering
                    .edits
                    .replace(it.span.start, it.declaration.span().start, "");
                let mut names = Vec::new();
                match &it.declaration {
                    Declaration::VariableDeclaration(it) => {
                        for declarator in &it.declarations {
                            for id in declarator.id.get_binding_identifiers() {
                                names.push(id.name.to_string());
                            }
                        }
                    }
                    Declaration::FunctionDeclaration(it) => {
                        names.extend(it.id.as_ref().map(|id| id.name.to_string()));
                    }
                    Declaration::ClassDeclaration(it) => {
                        names.extend(it.id.as_ref().map(|id| id.name.to_string()));
                    }
                    _ => {}
                }
                exports.extend(names.into_iter().map(|name| (name.clone(), name)));
            }
            Statement::ExportNamedDeclaration(it) => {
                lowering.edits.remove(source, it.span);
                for specifier in &it.specifiers {
                    let local = match &specifier.local {
                        ModuleExportName::IdentifierReference(id) => lowering
                            .target(id)
                            .cloned()
                            .unwrap_or_else(|| id.name.to_string()),
                        other => other.name().to_string(),
                    };
                    exports.push((specifier.exported.name().to_string(), local));
                }
            }
            Statement::ExportDefaultDeclaration(it) => {
                let start = it.declaration.span().start;
                let name = match &it.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(it) => it.id.as_ref(),
                    ExportDefaultDeclarationKind::ClassDeclaration(it) => it.id.as_ref(),
                    _ => None,
                };
                if let Some(id) = name {
                    lowering.edits.replace(it.span.start, start, "");
                    exports.push(("default".into(), id.name.to_string()));
                } else {
                    lowering
                        .edits
                        .replace(it.span.start, start, "const __kap_default = ");
                    lowering.edits.replace(it.span.end, it.span.end, ";");
                    exports.push(("default".into(), "__kap_default".into()));
                }
            }
            _ => {}
        }
    }

    let getters: Vec<String> = exports
        .iter()
        .map(|(name, value)| format!("{}: () => {value}", quote(name)))
        .collect();
    let prefix = format!(
        "'use strict';__kap.exports(module, {{{}}});{requires}",
        getters.join(", ")
    );
    lowering.edits.apply(&prefix, source)
}

/// Rewrites references to imported bindings, `import()` and `import.meta`.
#[derive(Default)]
struct Lowering {
    edits: Edits,
    imports: HashMap<SymbolId, String>,
    scoping: Option<Scoping>,
}

impl Lowering {
    fn target(&self, id: &IdentifierReference<'_>) -> Option<&String> {
        let scoping = self.scoping.as_ref()?;
        let symbol = scoping.get_reference(id.reference_id.get()?).symbol_id()?;
        self.imports.get(&symbol)
    }

    /// A call like `foo()` must not receive the module object as `this`.
    fn callee(&mut self, expression: &Expression<'_>) -> bool {
        if let Expression::Identifier(id) = expression
            && let Some(target) = self.target(id)
        {
            let text = format!("(0, {target})");
            self.edits.replace(id.span.start, id.span.end, text);
            return true;
        }
        false
    }
}

impl<'a> Visit<'a> for Lowering {
    // Handled by `lower_module`.
    fn visit_export_named_declaration(&mut self, _: &ExportNamedDeclaration<'a>) {}
    fn visit_export_from_declaration(&mut self, _: &ExportFromDeclaration<'a>) {}
    fn visit_import_declaration(&mut self, _: &ImportDeclaration<'a>) {}

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if let Some(target) = self.target(it).cloned() {
            self.edits.replace(it.span.start, it.span.end, target);
        }
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.shorthand {
            if let Expression::Identifier(id) = &it.value
                && let Some(target) = self.target(id)
            {
                let text = format!("{}: {target}", id.name);
                self.edits.replace(it.span.start, it.span.end, text);
            }
            return;
        }
        walk::walk_object_property(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if !self.callee(&it.callee) {
            self.visit_expression(&it.callee);
        }
        for argument in &it.arguments {
            self.visit_argument(argument);
        }
    }

    fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
        if !self.callee(&it.tag) {
            self.visit_expression(&it.tag);
        }
        self.visit_template_literal(&it.quasi);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let start = it.span.start;
        self.edits.replace(start, start + 6, "__kap.importDynamic");
        walk::walk_import_expression(self, it);
    }

    fn visit_import_meta(&mut self, it: &ImportMeta) {
        self.edits.replace(it.span.start, it.span.end, "__kap.meta");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, source: &str) -> Compiled {
        compile(Path::new(name), source.into(), None).unwrap()
    }

    #[test]
    fn keeps_commonjs_untouched() {
        let source = "const a = require('a');\ntry { require('b') } catch {}\nfunction f() { require('c') }\nreturn;";
        let compiled = run("x.js", source);
        assert_eq!(compiled.code, source);
        assert!(!compiled.esm);
        let seen: Vec<_> = compiled
            .imports
            .iter()
            .map(|i| (i.specifier.as_str(), i.conditional, i.guarded))
            .collect();
        assert_eq!(
            seen,
            [("a", false, false), ("b", true, true), ("c", true, false)]
        );
    }

    #[test]
    fn lowers_module_syntax_in_scripts() {
        let compiled = run("x.cjs", "#!/usr/bin/env node\nimport('a');");
        assert_eq!(compiled.code, "\n__kap.importDynamic('a');");
        let compiled = run("x.cjs", "#!/usr/bin/env node\nf();");
        assert_eq!(compiled.code, "\nf();");
        let compiled = run("x.js", "module.exports = () => import.meta.url;");
        assert!(
            compiled.code.contains("__kap.meta.url"),
            "{}",
            compiled.code
        );
        let compiled = run("x.js", "function f() { using a = import('a'); }");
        assert!(compiled.code.contains("__kap.importDynamic(\"a\")"));
        assert!(!compiled.code.contains("using a"), "{}", compiled.code);
    }

    #[test]
    fn lowers_modules() {
        let source = "import d, {x as y} from 'm';\nimport * as ns from './n';\nexport const [a, {b}] = [1, {b: y}];\nexport default () => y(d);\nexport {y as z, a as 'a-b'};\nexport * from 'q';\nconst o = {y, ns};\nfunction s(y) { return {y}; }\nimport('dyn');";
        let compiled = run("x.js", source);
        assert!(compiled.esm);
        let code = &compiled.code;
        assert_eq!(code.lines().count(), source.lines().count(), "{code}");
        for part in [
            "\"z\": () => __kap_m0[\"x\"]",
            "\"a-b\": () => a",
            "const __kap_default = () => (0, __kap_m0[\"x\"])(__kap_m0.default);",
            "{y: __kap_m0[\"x\"], ns: __kap_m1}",
            "function s(y) { return {y}; }",
            "__kap.star(exports, __kap.import(\"q\"))",
            "__kap.importDynamic('dyn')",
        ] {
            assert!(code.contains(part), "missing {part} in {code}");
        }
    }

    #[test]
    fn strips_typescript_and_new_syntax() {
        let compiled = run(
            "x.ts",
            "import type {T} from 'types';\nimport {U, v} from 'values';\nenum E { A = 1 }\nexport const f = (u: U): T => v<T>(u as any)!;\nexport const e = E.A;",
        );
        assert!(!compiled.code.contains("types"), "{}", compiled.code);
        assert_eq!(compiled.imports.len(), 1);
        let compiled = run("x.js", "function f() { using a = b(); }");
        assert!(!compiled.code.contains("using a"), "{}", compiled.code);
    }

    #[test]
    fn finds_electron_names() {
        let compiled = run(
            "x.js",
            "const {shell} = require('electron');\nconst e = require('electron');\ne.remote.foo;\nrequire('electron').app;",
        );
        assert_eq!(compiled.electron, ["shell", "remote", "app"]);
    }

    #[test]
    fn reports_syntax_errors_with_a_line() {
        let error = compile(Path::new("x.js"), "let a;\nlet = = 3".into(), None).unwrap_err();
        assert!(error.starts_with("x.js:2:"), "{error}");
        assert!(compile(Path::new("x.mjs"), "await 1".into(), None).is_err());
    }
}
