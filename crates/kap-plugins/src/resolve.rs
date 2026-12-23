//! Node's CommonJS resolution, confined to one plugin's install tree.

use crate::compile::{self, Compiled, ImportKind};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Node modules with a working implementation.
pub const SUPPORTED: &[&str] = &[
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "console",
    "constants",
    "crypto",
    "events",
    "fs",
    "fs/promises",
    "http",
    "https",
    "module",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "stream",
    "stream/promises",
    "string_decoder",
    "timers",
    "timers/promises",
    "tty",
    "url",
    "util",
    "util/types",
    "zlib",
];

/// Common HTTP libraries load these for features that uploads don't need. They load, but using one
/// throws.
pub const STUBBED: &[&str] = &[
    "dgram",
    "dns",
    "dns/promises",
    "domain",
    "http2",
    "net",
    "tls",
];

const UNSUPPORTED: &[&str] = &[
    "cluster",
    "diagnostics_channel",
    "inspector",
    "readline",
    "readline/promises",
    "repl",
    "sea",
    "sqlite",
    "stream/consumers",
    "stream/web",
    "sys",
    "test",
    "trace_events",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
];

const EXTENSIONS: &[&str] = &[
    "js", "json", "node", "cjs", "mjs", "ts", "mts", "cts", "tsx",
];

#[derive(Clone, Debug, PartialEq)]
pub enum Resolved {
    Builtin(String),
    Unsupported(String),
    File(PathBuf),
}

type CompileCache = Mutex<HashMap<PathBuf, Arc<Result<Compiled, String>>>>;

pub struct Resolver {
    root: PathBuf,
    packages: Mutex<HashMap<PathBuf, Option<Arc<Value>>>>,
    compiled: CompileCache,
}

impl Resolver {
    /// Files outside `root` can't be loaded as modules.
    pub fn new(root: &Path) -> std::io::Result<Self> {
        Ok(Self {
            root: canonicalize(root)?,
            packages: Mutex::default(),
            compiled: Mutex::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `from` is the importing file.
    pub fn resolve(
        &self,
        from: &Path,
        specifier: &str,
        kind: ImportKind,
    ) -> Result<Resolved, String> {
        let bare = specifier.strip_prefix("node:").unwrap_or(specifier);
        if specifier == "electron" || SUPPORTED.contains(&bare) || STUBBED.contains(&bare) {
            // Browserify-style packages such as `url/` or `events/` don't match, as in Node.
            return Ok(Resolved::Builtin(bare.to_owned()));
        }
        if specifier.starts_with("node:") {
            return Ok(Resolved::Unsupported(bare.to_owned()));
        }
        let directory = from.parent().unwrap_or(&self.root);
        let missing = || {
            format!(
                "Cannot find module '{specifier}'\nRequire stack:\n- {}",
                from.display()
            )
        };
        let relative = matches!(specifier, "." | "..")
            || specifier.starts_with("./")
            || specifier.starts_with("../");
        if relative || Path::new(specifier).is_absolute() {
            let path = normalize(&directory.join(specifier));
            let found = if specifier.ends_with('/') || matches!(specifier, "." | "..") {
                self.directory(&path)
            } else {
                self.file_or_directory(&path)
            };
            return self.confine(found.ok_or_else(missing)?).map(Resolved::File);
        }
        if specifier.starts_with('#') {
            let (package, json) = self.scope(directory).ok_or_else(missing)?;
            let target = json
                .get("imports")
                .and_then(|map| subpath(map, specifier, kind))
                .ok_or_else(missing)?;
            return if target.starts_with("./") {
                let path = self.file_or_directory(&normalize(&package.join(target)));
                self.confine(path.ok_or_else(missing)?).map(Resolved::File)
            } else {
                self.resolve(&package.join("package.json"), &target, kind)
            };
        }

        let split = specifier.match_indices('/').map(|(index, _)| index);
        let end = split
            .into_iter()
            .nth(usize::from(specifier.starts_with('@')));
        let (name, rest) = specifier.split_at(end.unwrap_or(specifier.len()));
        let rest = rest.trim_start_matches('/');

        // A package may import itself by name through its `exports`.
        if let Some((package, json)) = self.scope(directory)
            && json.get("name").and_then(Value::as_str) == Some(name)
            && json.get("exports").is_some()
        {
            let found = self
                .package_file(&package, rest, kind)
                .ok_or_else(missing)?;
            return self.confine(found).map(Resolved::File);
        }
        for ancestor in directory.ancestors() {
            if !ancestor.starts_with(&self.root) {
                break;
            }
            if ancestor.file_name().is_some_and(|n| n == "node_modules") {
                continue;
            }
            let package = ancestor.join("node_modules").join(name);
            if let Some(found) = self.package_file(&package, rest, kind) {
                return self.confine(found).map(Resolved::File);
            }
        }
        if UNSUPPORTED.contains(&bare) {
            return Ok(Resolved::Unsupported(bare.to_owned()));
        }
        Err(missing())
    }

    /// The file that `import` or `require` of a whole package loads.
    pub fn entry(&self, package: &Path) -> Option<PathBuf> {
        [ImportKind::Require, ImportKind::Import]
            .into_iter()
            .find_map(|kind| self.package_file(package, "", kind))
            .and_then(|path| self.confine(path).ok())
    }

    fn package_file(&self, package: &Path, rest: &str, kind: ImportKind) -> Option<PathBuf> {
        if let Some(exports) = self
            .package(package)
            .as_ref()
            .and_then(|j| j.get("exports"))
            && !exports.is_null()
        {
            let key = if rest.is_empty() {
                ".".to_owned()
            } else {
                format!("./{rest}")
            };
            let target = subpath(exports, &key, kind)?;
            return existing(normalize(&package.join(target)));
        }
        if rest.is_empty() {
            self.directory(package)
                .or_else(|| existing(package.with_extension("js")))
        } else {
            self.file_or_directory(&normalize(&package.join(rest)))
        }
    }

    fn file_or_directory(&self, path: &Path) -> Option<PathBuf> {
        file(path).or_else(|| self.directory(path))
    }

    fn directory(&self, path: &Path) -> Option<PathBuf> {
        if !path.is_dir() {
            return None;
        }
        let json = self.package(path);
        let main = json
            .as_ref()
            .and_then(|json| json.get("main"))
            .and_then(Value::as_str)
            .filter(|main| !main.is_empty());
        main.and_then(|main| {
            let main = normalize(&path.join(main));
            file(&main).or_else(|| file(&main.join("index")))
        })
        .or_else(|| file(&path.join("index")))
        .or_else(|| {
            // Newer ES module packages may only declare `module`.
            let module = json.as_ref()?.get("module")?.as_str()?;
            file(&normalize(&path.join(module)))
        })
    }

    fn confine(&self, path: PathBuf) -> Result<PathBuf, String> {
        let path = canonicalize(&path).map_err(|error| error.to_string())?;
        if path.starts_with(&self.root) {
            Ok(path)
        } else {
            Err(format!(
                "Cannot load '{}': it is outside the plugin",
                path.display()
            ))
        }
    }

    /// Parsed package.json of exactly this directory.
    pub fn package(&self, directory: &Path) -> Option<Arc<Value>> {
        let mut packages = self.packages.lock().unwrap();
        packages
            .entry(directory.to_owned())
            .or_insert_with(|| {
                let text = fs::read(directory.join("package.json")).ok()?;
                let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
                serde_json::from_slice(text).ok().map(Arc::new)
            })
            .clone()
    }

    /// The package that contains `directory`.
    fn scope(&self, directory: &Path) -> Option<(PathBuf, Arc<Value>)> {
        directory
            .ancestors()
            .take_while(|path| path.starts_with(&self.root))
            .take_while(|path| path.file_name().is_none_or(|n| n != "node_modules"))
            .find_map(|path| Some((path.to_owned(), self.package(path)?)))
    }

    pub fn compile(&self, path: &Path) -> Arc<Result<Compiled, String>> {
        if let Some(found) = self.compiled.lock().unwrap().get(path) {
            return found.clone();
        }
        let result = fs::read(path)
            .map_err(|error| format!("{}: {error}", path.display()))
            .and_then(|bytes| {
                let source = String::from_utf8_lossy(&bytes);
                let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
                if path.extension().is_some_and(|e| e == "json") {
                    return Ok(Compiled {
                        code: source.to_owned(),
                        ..Compiled::default()
                    });
                }
                let module = path
                    .parent()
                    .and_then(|directory| self.scope(directory))
                    .and_then(|(_, json)| Some(json.get("type")?.as_str()? == "module"));
                compile::compile(path, source, module)
            });
        let result = Arc::new(result);
        self.compiled
            .lock()
            .unwrap()
            .insert(path.to_owned(), result.clone());
        result
    }

    /// Finds what would stop the plugin before running it: missing or unsupported modules that load
    /// unconditionally anywhere, and any unsupported use in the plugin's own files.
    pub fn problems(&self, entry: &Path) -> Vec<String> {
        let mut problems: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // Whether loading the plugin always loads this file.
        let mut queue = vec![(entry.to_owned(), true)];
        while let Some((path, always)) = queue.pop() {
            if !seen.insert((path.clone(), always))
                || (!always && seen.contains(&(path.clone(), true)))
            {
                continue;
            }
            let own = self.is_own(entry, &path);
            let mut report = |problem: String| {
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
            };
            match path.extension().and_then(|e| e.to_str()) {
                Some("json") => continue,
                Some("node") => {
                    if always || own {
                        report(format!("uses the native addon {}", file_name(&path)));
                    }
                    continue;
                }
                _ => {}
            }
            let compiled = self.compile(&path);
            let compiled = match compiled.as_ref() {
                Ok(compiled) => compiled,
                Err(error) => {
                    if always || own {
                        report(format!("has code that can't be parsed: {error}"));
                    }
                    continue;
                }
            };
            if own {
                for name in &compiled.electron {
                    if crate::js::ELECTRON_UNSUPPORTED.contains(&name.as_str()) {
                        report(format!("uses Electron's {name}, which Kap no longer has"));
                    }
                }
            }
            for import in &compiled.imports {
                let needed = !import.guarded && (own || (always && !import.conditional));
                match self.resolve(&path, &import.specifier, import.kind) {
                    Ok(Resolved::File(next)) => {
                        if own && !import.guarded && is_package(&next, "ws") {
                            report("needs WebSockets (ws), which are not supported".into());
                        }
                        // Lazily loaded dependency code is only worth following for own files.
                        if own || (always && !import.conditional && !import.guarded) {
                            queue.push((next, always && !import.conditional && !import.guarded));
                        }
                    }
                    Ok(Resolved::Unsupported(name)) if needed => {
                        report(format!("needs the unsupported Node module “{name}”"));
                    }
                    Err(_) if needed => {
                        report(format!("needs the missing module “{}”", import.specifier));
                    }
                    _ => {}
                }
            }
        }
        problems
    }

    /// Part of the plugin itself rather than of a dependency.
    fn is_own(&self, entry: &Path, path: &Path) -> bool {
        let depth = |path: &Path| {
            path.components()
                .filter(|c| c.as_os_str() == "node_modules")
                .count()
        };
        let package = entry
            .parent()
            .and_then(|directory| self.scope(directory))
            .map_or_else(|| self.root.clone(), |(path, _)| path);
        path.starts_with(&package) && depth(path) == depth(entry)
    }
}

fn is_package(path: &Path, name: &str) -> bool {
    let parts: Vec<_> = path.components().map(|c| c.as_os_str()).collect();
    parts
        .windows(2)
        .any(|pair| pair[0] == "node_modules" && pair[1] == name)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn existing(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

fn file(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_owned());
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    if let Some(found) = EXTENSIONS
        .iter()
        .find_map(|extension| existing(path.with_file_name(format!("{name}.{extension}"))))
    {
        return Some(found);
    }
    // TypeScript sources import each other by their compiled names.
    let (stem, extension) = name.rsplit_once('.')?;
    let typescript: &[&str] = match extension {
        "js" => &["ts", "tsx"],
        "mjs" => &["mts"],
        "cjs" => &["cts"],
        _ => &[],
    };
    typescript
        .iter()
        .find_map(|extension| existing(path.with_file_name(format!("{stem}.{extension}"))))
}

/// Looks `key` up in an `exports` or `imports` map.
fn subpath(map: &Value, key: &str, kind: ImportKind) -> Option<String> {
    let keyed = map
        .as_object()
        .is_some_and(|map| map.keys().any(|k| k.starts_with('.') || k.starts_with('#')));
    if !keyed {
        return if key == "." { target(map, kind) } else { None };
    }
    let map = map.as_object()?;
    if let Some(value) = map.get(key) {
        return target(value, kind);
    }
    let (value, matched, _) = map
        .iter()
        .filter_map(|(pattern, value)| {
            if let Some((prefix, suffix)) = pattern.split_once('*') {
                let rest = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
                Some((value, rest, prefix.len()))
            } else if pattern.ends_with('/') {
                Some((value, key.strip_prefix(pattern.as_str())?, pattern.len()))
            } else {
                None
            }
        })
        .max_by_key(|(_, _, length)| *length)?;
    let target = target(value, kind)?;
    Some(if target.contains('*') {
        target.replace('*', matched)
    } else {
        target + matched
    })
}

fn target(value: &Value, kind: ImportKind) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items.iter().find_map(|item| target(item, kind)),
        Value::Object(map) => {
            let conditions: &[&str] = match kind {
                ImportKind::Require => &["node", "require", "default"],
                ImportKind::Import => &["node", "import", "default"],
            };
            // serde_json sorts keys, so use the usual priority instead of the declared order.
            conditions
                .iter()
                .find_map(|condition| target(map.get(*condition)?, kind))
        }
        _ => None,
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            part => output.push(part),
        }
    }
    output
}

/// Without Windows' `\\?\` prefix, which plugins would see in `__dirname`.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && let Some(short) = text.strip_prefix(r"\\?\")
        && !short.starts_with("UNC")
    {
        return Ok(PathBuf::from(short));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> (tempfile::TempDir, Resolver) {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let resolver = Resolver::new(dir.path()).unwrap();
        (dir, resolver)
    }

    #[test]
    fn follows_node_resolution() {
        let (_dir, resolver) = tree(&[
            ("node_modules/p/index.js", ""),
            ("node_modules/p/lib/x.json", "{}"),
            ("node_modules/p/node_modules/dep/main.js", ""),
            (
                "node_modules/p/node_modules/dep/package.json",
                r#"{"main":"main"}"#,
            ),
            ("node_modules/dep/index.js", ""),
            (
                "node_modules/@s/e/package.json",
                r##"{"name":"@s/e","imports":{"#i":"./in.js"},"exports":{".":{"import":"./m.mjs","require":"./c.cjs"},"./f/*":"./files/*.js"}}"##,
            ),
            ("node_modules/@s/e/m.mjs", ""),
            ("node_modules/@s/e/c.cjs", ""),
            ("node_modules/@s/e/in.js", ""),
            ("node_modules/@s/e/files/a.js", ""),
        ]);
        let from = resolver.root().join("node_modules/p/index.js");
        let check = |from: &Path, specifier: &str, kind, expected: &str| {
            assert_eq!(
                resolver.resolve(from, specifier, kind),
                Ok(Resolved::File(
                    resolver.root().join("node_modules").join(expected)
                )),
            );
        };
        use ImportKind::*;
        check(&from, "./lib/x", Require, "p/lib/x.json");
        check(&from, "dep", Require, "p/node_modules/dep/main.js");
        check(&from, "@s/e", Require, "@s/e/c.cjs");
        check(&from, "@s/e", Import, "@s/e/m.mjs");
        check(&from, "@s/e/f/a", Require, "@s/e/files/a.js");
        let inner = resolver.root().join("node_modules/@s/e/c.cjs");
        check(&inner, "#i", Require, "@s/e/in.js");
        check(&inner, "@s/e/f/a", Require, "@s/e/files/a.js");
        check(&inner, "dep", Require, "dep/index.js");
        assert!(resolver.resolve(&from, "@s/e/in.js", Require).is_err());
        assert_eq!(
            resolver.resolve(&from, "node:fs", Require),
            Ok(Resolved::Builtin("fs".into()))
        );
        assert_eq!(
            resolver.resolve(&from, "vm", Require),
            Ok(Resolved::Unsupported("vm".into()))
        );
    }

    #[test]
    fn stays_inside_the_tree() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("x.js"), "").unwrap();
        let (_dir, resolver) = tree(&[("node_modules/p/index.js", "")]);
        let from = resolver.root().join("node_modules/p/index.js");
        let path = outside.path().join("x.js");
        let error = resolver
            .resolve(&from, path.to_str().unwrap(), ImportKind::Require)
            .unwrap_err();
        assert!(error.contains("outside the plugin"), "{error}");
        #[cfg(unix)]
        {
            let link = resolver.root().join("node_modules/p/link.js");
            std::os::unix::fs::symlink(&path, link).unwrap();
            assert!(
                resolver
                    .resolve(&from, "./link", ImportKind::Require)
                    .is_err()
            );
        }
    }

    #[test]
    fn reports_problems_without_running() {
        let (_dir, resolver) = tree(&[
            ("node_modules/p/package.json", "{}"),
            (
                "node_modules/p/index.js",
                "require('dep'); const {BrowserWindow} = require('electron'); try { require('nope') } catch {} () => require('vm')",
            ),
            (
                "node_modules/dep/index.js",
                "require('cluster'); () => require('worker_threads')",
            ),
        ]);
        let entry = resolver.root().join("node_modules/p/index.js");
        let problems = resolver.problems(&entry).join("\n");
        assert!(problems.contains("BrowserWindow"), "{problems}");
        assert!(problems.contains("“vm”"), "{problems}");
        assert!(problems.contains("“cluster”"), "{problems}");
        assert!(!problems.contains("worker_threads"), "{problems}");
        assert!(!problems.contains("nope"), "{problems}");
    }
}
