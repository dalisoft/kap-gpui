//! Node's CommonJS resolution, confined to one plugin's install tree.

use crate::compile::{self, Compiled, ImportKind};
use serde_json::Value;
use std::{
    cell::RefCell,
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

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    File,
    Folder,
    Missing,
}

impl Kind {
    fn of(data: std::io::Result<fs::Metadata>) -> Self {
        match data {
            Ok(data) if data.is_file() => Self::File,
            Ok(data) if data.is_dir() => Self::Folder,
            _ => Self::Missing,
        }
    }
}

/// Questions to the file system about one resolution. `problems` resolves thousands of imports in
/// one go, so there each path is only looked up once. While a plugin runs nothing is remembered: it
/// may create and move files.
#[derive(Default)]
struct Lookup {
    remember: bool,
    /// The kind of a path, and whether it is a link.
    kinds: RefCell<HashMap<PathBuf, (Kind, bool)>>,
    folders: RefCell<HashMap<PathBuf, PathBuf>>,
}

impl Lookup {
    fn kind(&self, path: &Path) -> Kind {
        if !self.remember {
            return Kind::of(fs::metadata(path));
        }
        if let Some((kind, _)) = self.kinds.borrow().get(path) {
            return *kind;
        }
        let data = fs::symlink_metadata(path);
        let link = data.as_ref().is_ok_and(fs::Metadata::is_symlink);
        let kind = Kind::of(if link { fs::metadata(path) } else { data });
        let known = (kind, link);
        self.kinds.borrow_mut().insert(path.to_owned(), known);
        kind
    }

    fn is_folder(&self, path: &Path) -> bool {
        self.kind(path) == Kind::Folder
    }

    fn existing(&self, path: PathBuf) -> Option<PathBuf> {
        (self.kind(&path) == Kind::File).then_some(path)
    }

    fn file(&self, path: &Path) -> Option<PathBuf> {
        if self.kind(path) == Kind::File {
            return Some(path.to_owned());
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        if let Some(found) = EXTENSIONS
            .iter()
            .find_map(|extension| self.existing(path.with_file_name(format!("{name}.{extension}"))))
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
            .find_map(|extension| self.existing(path.with_file_name(format!("{stem}.{extension}"))))
    }

    /// `path` without links. That needs a system call for every parent, so files known not to be
    /// links share the answer for their folder.
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        if let Some((Kind::File, false)) = self.kinds.borrow().get(path)
            && let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        {
            if let Some(folder) = self.folders.borrow().get(parent) {
                return Ok(folder.join(name));
            }
            let folder = canonicalize(parent)?;
            let path = folder.join(name);
            self.folders.borrow_mut().insert(parent.to_owned(), folder);
            return Ok(path);
        }
        canonicalize(path)
    }
}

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
        self.resolve_with(&Lookup::default(), from, specifier, kind)
    }

    fn resolve_with(
        &self,
        lookup: &Lookup,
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
                self.directory(lookup, &path)
            } else {
                self.file_or_directory(lookup, &path)
            };
            return self
                .confine(lookup, found.ok_or_else(missing)?)
                .map(Resolved::File);
        }
        if specifier.starts_with('#') {
            let (package, json) = self.scope(directory).ok_or_else(missing)?;
            let target = json
                .get("imports")
                .and_then(|map| subpath(map, specifier, kind))
                .ok_or_else(missing)?;
            return if target.starts_with("./") {
                let path = self.file_or_directory(lookup, &normalize(&package.join(target)));
                self.confine(lookup, path.ok_or_else(missing)?)
                    .map(Resolved::File)
            } else {
                self.resolve_with(lookup, &package.join("package.json"), &target, kind)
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
                .package_file(lookup, &package, rest, kind)
                .ok_or_else(missing)?;
            return self.confine(lookup, found).map(Resolved::File);
        }
        for ancestor in directory.ancestors() {
            if !ancestor.starts_with(&self.root) {
                break;
            }
            if ancestor.file_name().is_some_and(|n| n == "node_modules") {
                continue;
            }
            let packages = ancestor.join("node_modules");
            // Most folders have none, so don't look for every possible file in it.
            if !lookup.is_folder(&packages) {
                continue;
            }
            let package = packages.join(name);
            if let Some(found) = self.package_file(lookup, &package, rest, kind) {
                return self.confine(lookup, found).map(Resolved::File);
            }
        }
        if UNSUPPORTED.contains(&bare) {
            return Ok(Resolved::Unsupported(bare.to_owned()));
        }
        Err(missing())
    }

    /// The file that `import` or `require` of a whole package loads.
    pub fn entry(&self, package: &Path) -> Option<PathBuf> {
        let lookup = Lookup::default();
        [ImportKind::Require, ImportKind::Import]
            .into_iter()
            .find_map(|kind| self.package_file(&lookup, package, "", kind))
            .and_then(|path| self.confine(&lookup, path).ok())
    }

    fn package_file(
        &self,
        lookup: &Lookup,
        package: &Path,
        rest: &str,
        kind: ImportKind,
    ) -> Option<PathBuf> {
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
            return lookup.existing(normalize(&package.join(target)));
        }
        if rest.is_empty() {
            self.directory(lookup, package)
                .or_else(|| lookup.existing(package.with_extension("js")))
        } else if !lookup.is_folder(package) {
            None
        } else {
            self.file_or_directory(lookup, &normalize(&package.join(rest)))
        }
    }

    fn file_or_directory(&self, lookup: &Lookup, path: &Path) -> Option<PathBuf> {
        lookup.file(path).or_else(|| self.directory(lookup, path))
    }

    fn directory(&self, lookup: &Lookup, path: &Path) -> Option<PathBuf> {
        if !lookup.is_folder(path) {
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
            lookup
                .file(&main)
                .or_else(|| lookup.file(&main.join("index")))
        })
        .or_else(|| lookup.file(&path.join("index")))
        .or_else(|| {
            // Newer ES module packages may only declare `module`.
            let module = json.as_ref()?.get("module")?.as_str()?;
            lookup.file(&normalize(&path.join(module)))
        })
    }

    fn confine(&self, lookup: &Lookup, path: PathBuf) -> Result<PathBuf, String> {
        let path = lookup
            .canonicalize(&path)
            .map_err(|error| error.to_string())?;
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
        if let Some(known) = packages.get(directory) {
            return known.clone();
        }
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
                let mut source = String::from_utf8(bytes)
                    .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
                if source.starts_with('\u{feff}') {
                    source.drain(..'\u{feff}'.len_utf8());
                }
                if path.extension().is_some_and(|e| e == "json") {
                    return Ok(Compiled {
                        code: source,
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
        let lookup = Lookup {
            remember: true,
            ..Lookup::default()
        };
        let mut seen = std::collections::HashSet::new();
        let is_own = self.own_files(entry);
        // Whether loading the plugin always loads this file.
        let mut queue = vec![(entry.to_owned(), true)];
        while let Some((path, always)) = queue.pop() {
            if !seen.insert((path.clone(), always))
                || (!always && seen.contains(&(path.clone(), true)))
            {
                continue;
            }
            let own = is_own(&path);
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
                let loads = always && !import.conditional && !import.guarded;
                // Lazily loaded dependency code is only worth following for own files.
                if !own && !loads {
                    continue;
                }
                let needed = !import.guarded;
                match self.resolve_with(&lookup, &path, &import.specifier, import.kind) {
                    Ok(Resolved::File(next)) => {
                        if own && !import.guarded && is_package(&next, "ws") {
                            report("needs WebSockets (ws), which are not supported".into());
                        }
                        queue.push((next, loads));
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

    /// Tells which files are part of the plugin itself rather than of a dependency.
    fn own_files(&self, entry: &Path) -> impl Fn(&Path) -> bool {
        let depth = |path: &Path| {
            path.components()
                .filter(|c| c.as_os_str() == "node_modules")
                .count()
        };
        let package = entry
            .parent()
            .and_then(|directory| self.scope(directory))
            .map_or_else(|| self.root.clone(), |(path, _)| path);
        let own = depth(entry);
        move |path| path.starts_with(&package) && depth(path) == own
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

    #[cfg(unix)]
    #[test]
    fn remembers_links_correctly() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("x.js"), "").unwrap();
        let (_dir, resolver) = tree(&[
            ("node_modules/p/index.js", ""),
            ("node_modules/p/lib/a.js", ""),
            ("node_modules/p/lib/b.js", ""),
            ("node_modules/.store/dep/index.js", ""),
        ]);
        let modules = resolver.root().join("node_modules");
        symlink(outside.path(), modules.join("p/out")).unwrap();
        symlink(outside.path().join("x.js"), modules.join("p/lib/x.js")).unwrap();
        symlink("a.js", modules.join("p/lib/alias.js")).unwrap();
        symlink("lib", modules.join("p/linked")).unwrap();
        symlink(".store/dep", modules.join("dep")).unwrap();
        let from = modules.join("p/index.js");
        let lookup = Lookup {
            remember: true,
            ..Lookup::default()
        };
        // Twice, so that the second round only sees remembered answers.
        for _ in 0..2 {
            for (specifier, expected) in [
                ("./lib/a", Some("p/lib/a.js")),
                ("./lib/alias", Some("p/lib/a.js")),
                ("./linked/b", Some("p/lib/b.js")),
                ("dep", Some(".store/dep/index.js")),
                ("./lib/x", None),
                ("./out/x", None),
                ("./lib/../out/x", None),
                ("./lib/none", None),
            ] {
                let found = resolver.resolve_with(&lookup, &from, specifier, ImportKind::Require);
                assert_eq!(
                    found,
                    resolver.resolve(&from, specifier, ImportKind::Require)
                );
                let expected = expected.map(|path| Resolved::File(modules.join(path)));
                assert_eq!(found.ok(), expected, "{specifier}");
            }
        }
    }

    #[test]
    fn sees_files_created_later() {
        let (_dir, resolver) = tree(&[("node_modules/p/index.js", "require('./late')")]);
        let entry = resolver.root().join("node_modules/p/index.js");
        let late = entry.with_file_name("late.js");
        assert_eq!(resolver.problems(&entry).len(), 1);
        fs::write(&late, "").unwrap();
        assert!(resolver.problems(&entry).is_empty());
        let found = || resolver.resolve(&entry, "./late", ImportKind::Require);
        assert_eq!(found(), Ok(Resolved::File(late.clone())));
        fs::remove_file(&late).unwrap();
        assert!(found().is_err());
    }

    #[test]
    fn reads_marked_and_broken_text() {
        let (_dir, resolver) = tree(&[("marked.js", "\u{feff}f()"), ("marked.json", "\u{feff}{}")]);
        let code = |name: &str| {
            let compiled = resolver.compile(&resolver.root().join(name));
            compiled.as_ref().as_ref().unwrap().code.clone()
        };
        assert_eq!(code("marked.js"), "f()");
        assert_eq!(code("marked.json"), "{}");
        fs::write(resolver.root().join("broken.js"), b"f('\xff')").unwrap();
        assert_eq!(code("broken.js"), "f('\u{fffd}')");
    }
}
