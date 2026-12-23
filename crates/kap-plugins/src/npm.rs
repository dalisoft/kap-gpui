//! A small npm client: resolves the production dependencies of one package, checks the integrity of
//! every tarball and unpacks them. Lifecycle scripts never run.

use crate::{hex, http, platform};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kap_core::{CancelToken, Error, Result};
use node_semver::{Range, Version};
use serde_json::{Map, Value};
use sha2::Digest;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
};

pub const REGISTRY: &str = "https://registry.npmjs.org";
const PARALLEL: usize = 8;
const MAX_JSON: usize = 64 << 20;
const MAX_TARBALL: usize = 256 << 20;
const UNPACK_LIMITS: Limits = Limits {
    bytes: 1 << 30,
    entries: 100_000,
};
/// No system accepts longer paths.
const MAX_PATH: usize = 4096;
const MAX_PACKAGES: usize = 2_000;

/// Whether a name is safe in paths and URLs.
pub fn is_valid_name(name: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '_'])
            && part != "node_modules"
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
    };
    name.len() <= 214
        && match name.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(scope, name)| part(scope) && part(name)),
            None => part(name),
        }
}

#[derive(Clone, Copy)]
struct Limits {
    /// Decompressed, for the whole install. Headers and padding count too.
    bytes: u64,
    /// Entries of any kind and the folders they imply, per package.
    entries: usize,
}

/// Fails as soon as more than `limit` bytes came out, before the tar reader can collect them.
struct Capped<'a, R> {
    inner: R,
    total: &'a AtomicU64,
    limit: u64,
}

impl<R: Read> Read for Capped<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        let total = self.total.fetch_add(read as u64, Ordering::Relaxed) + read as u64;
        if total > self.limit {
            return Err(io::Error::other("the package is too large"));
        }
        Ok(read)
    }
}

pub struct Registry {
    base: String,
    cancel: CancelToken,
    documents: Mutex<HashMap<String, Arc<Value>>>,
}

/// One package at its place in the tree.
#[derive(Debug)]
struct Placed {
    /// Relative to the install root, e.g. `node_modules/a/node_modules/b`.
    path: PathBuf,
    name: String,
    manifest: Value,
    optional: bool,
}

impl Registry {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            cancel: CancelToken::new(),
            documents: Mutex::default(),
        }
    }

    fn json(&self, path: &str, accept: &str) -> Result<Value> {
        let url = format!("{}/{path}", self.base);
        let bytes = http::fetch(&url, accept, MAX_JSON, &self.cancel)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Published Kap plugins with their latest manifests.
    pub fn search(&self) -> Result<Vec<Value>> {
        let found = self.json(
            "-/v1/search?text=keywords:kap-plugin&size=250",
            "application/json",
        )?;
        let names: Vec<String> = found["objects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| {
                let flag = &item["flags"]["deprecated"];
                flag.is_null() || *flag == Value::Bool(false)
            })
            .filter_map(|item| item["package"]["name"].as_str())
            .filter(|name| name.starts_with("kap-") && is_valid_name(name))
            .map(str::to_owned)
            .collect();
        let manifests = parallel(&names, |name| self.latest(name));
        Ok(names
            .iter()
            .zip(manifests)
            .filter_map(|(name, manifest)| match manifest {
                Ok(manifest) => Some(manifest),
                Err(error) => {
                    log::warn!("skipping {name}: {error}");
                    None
                }
            })
            .filter(|manifest| !is_deprecated(manifest))
            .collect())
    }

    /// The full manifest of the newest version, including the `kap` field.
    pub fn latest(&self, name: &str) -> Result<Value> {
        self.json(&format!("{}/latest", escape(name)), "application/json")
    }

    fn document(&self, name: &str) -> Result<Arc<Value>> {
        if let Some(found) = self.documents.lock().unwrap().get(name) {
            return Ok(found.clone());
        }
        // The short form has everything needed to install.
        let accept = "application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8";
        let document = Arc::new(self.json(&escape(name), accept)?);
        self.documents
            .lock()
            .unwrap()
            .insert(name.to_owned(), document.clone());
        Ok(document)
    }

    /// Downloads a package and its dependencies into `root/node_modules`. Tarballs download
    /// while the rest of the tree resolves.
    pub fn install(&self, manifest: Value, root: &Path) -> Result<()> {
        let unpacked = AtomicU64::new(0);
        // Stops the downloads when the tree can't be resolved.
        let abort = CancelToken::new();
        let (queue, packages) = mpsc::channel::<(usize, Arc<Placed>)>();
        let packages = Mutex::new(packages);
        let results = Mutex::new(Vec::new());
        let tree = std::thread::scope(|scope| {
            for _ in 0..PARALLEL {
                scope.spawn(|| {
                    loop {
                        // The lock is released before the work starts.
                        let next = packages.lock().unwrap().recv();
                        let Ok((index, package)) = next else {
                            break;
                        };
                        if !abort.is_canceled() {
                            let result = self.unpack(&package, root, &unpacked, &abort);
                            results.lock().unwrap().push((index, result));
                        }
                    }
                });
            }
            // Dropped when this returns or panics, which ends the threads.
            let queue = queue;
            let tree = self.resolve(manifest, |index, package| {
                let _ = queue.send((index, package.clone()));
            });
            if tree.is_err() {
                abort.cancel();
            }
            tree
        })?;
        let mut results = results.into_inner().unwrap();
        results.sort_unstable_by_key(|(index, _)| *index);
        for (index, result) in results {
            if let Err(error) = result {
                let package = &tree[index];
                let error = Error::other(format!("{}: {error}", package.name));
                if !package.optional {
                    return Err(error);
                }
                log::warn!("skipping an optional dependency: {error}");
                let _ = fs::remove_dir_all(root.join(&package.path));
            }
        }
        Ok(())
    }

    /// Lays packages out as npm does: at the top, or below their dependent when versions conflict.
    /// `found` gets every package as soon as its place is known.
    fn resolve(
        &self,
        manifest: Value,
        found: impl Fn(usize, &Arc<Placed>),
    ) -> Result<Vec<Arc<Placed>>> {
        let name = manifest["name"].as_str().unwrap_or_default().to_owned();
        let mut tree = vec![Arc::new(Placed {
            path: Path::new("node_modules").join(&name),
            name,
            manifest,
            optional: false,
        })];
        found(0, &tree[0]);
        let mut versions: HashMap<PathBuf, String> = HashMap::new();
        versions.insert(tree[0].path.clone(), text(&tree[0].manifest, "version"));
        let mut layer = 0..1;
        while !layer.is_empty() {
            let wanted: Vec<_> = layer
                .clone()
                .flat_map(|index| {
                    dependencies(&tree[index].manifest)
                        .into_iter()
                        .map(move |dependency| (index, dependency))
                })
                .collect();
            let names: HashSet<&str> = wanted.iter().map(|(_, d)| d.package.as_str()).collect();
            let names: Vec<&str> = names.into_iter().collect();
            let mut failures: HashMap<&str, Error> = names
                .iter()
                .copied()
                .zip(parallel(&names, |name| self.document(name)))
                .filter_map(|(name, result)| Some((name, result.err()?)))
                .collect();
            let start = tree.len();
            for (index, dependency) in &wanted {
                let optional = dependency.optional || tree[*index].optional;
                let parent = tree[*index].path.clone();
                let alias = Path::new("node_modules").join(&dependency.name);
                // What `require` in the parent would find.
                let visible = parent
                    .ancestors()
                    .filter(|path| path.file_name().is_none_or(|n| n != "node_modules"))
                    .map(|path| path.join(&alias))
                    .find_map(|path| versions.get(&path));
                if let Some(version) = visible
                    && dependency.accepts(version)
                {
                    continue;
                }
                let picked = match failures.remove(dependency.package.as_str()) {
                    Some(error) => Err(error),
                    None => self
                        .document(&dependency.package)
                        .and_then(|document| dependency.pick(&document).cloned()),
                };
                let manifest = match picked {
                    Ok(manifest) => manifest,
                    Err(error) if optional => {
                        log::warn!("skipping an optional dependency: {error}");
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let fits = platform::platform_matches(manifest.get("os"), node_platform())
                    && platform::platform_matches(manifest.get("cpu"), node_arch());
                if optional && !fits {
                    continue;
                }
                let path = if visible.is_some() {
                    parent.join(&alias)
                } else {
                    alias
                };
                versions.insert(path.clone(), text(&manifest, "version"));
                tree.push(Arc::new(Placed {
                    path,
                    name: dependency.package.clone(),
                    manifest,
                    optional,
                }));
                if tree.len() > MAX_PACKAGES {
                    return Err(Error::other("the plugin has too many dependencies"));
                }
                found(tree.len() - 1, &tree[tree.len() - 1]);
            }
            layer = start..tree.len();
        }
        Ok(tree)
    }

    fn unpack(
        &self,
        package: &Placed,
        root: &Path,
        unpacked: &AtomicU64,
        cancel: &CancelToken,
    ) -> Result<()> {
        let dist = &package.manifest["dist"];
        let url = dist["tarball"]
            .as_str()
            .ok_or_else(|| Error::other("the registry lists no download"))?;
        if !url.starts_with("https://") && !url.starts_with(&format!("{}/", self.base)) {
            return Err(Error::other("the download address is not secure"));
        }
        let data = http::fetch(url, "*/*", MAX_TARBALL, cancel)?;
        verify(&data, dist)?;
        extract(&data, &root.join(&package.path), unpacked, UNPACK_LIMITS)
    }
}

fn text(manifest: &Value, field: &str) -> String {
    manifest[field].as_str().unwrap_or_default().to_owned()
}

pub fn is_deprecated(manifest: &Value) -> bool {
    match &manifest["deprecated"] {
        Value::String(text) => !text.is_empty(),
        value => *value == Value::Bool(true),
    }
}

fn escape(name: &str) -> String {
    name.replace('/', "%2f")
}

fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

#[derive(Debug)]
struct Dependency {
    /// Folder name, which differs from `package` for `npm:` aliases.
    name: String,
    package: String,
    range: String,
    optional: bool,
}

fn dependencies(manifest: &Value) -> Vec<Dependency> {
    // Part of the tarball already.
    let bundled = ["bundleDependencies", "bundledDependencies"]
        .iter()
        .find_map(|field| manifest.get(*field));
    let is_bundled = |name: &str| match bundled {
        Some(Value::Bool(all)) => *all,
        Some(Value::Array(names)) => names.iter().any(|item| item == name),
        _ => false,
    };
    let empty = Map::new();
    let optional = manifest["optionalDependencies"].as_object();
    let optional = optional.unwrap_or(&empty);
    let required = manifest["dependencies"].as_object().unwrap_or(&empty);
    let required = required
        .iter()
        // npm lists optional ones in both.
        .filter(|(name, _)| !optional.contains_key(*name));
    required
        .map(|(name, range)| (name, range, false))
        .chain(optional.iter().map(|(name, range)| (name, range, true)))
        .filter(|(name, _, _)| !is_bundled(name))
        .map(|(name, range, optional)| {
            let range = range.as_str().unwrap_or("*").trim();
            let (package, range) = match range.strip_prefix("npm:") {
                Some(alias) => match alias.char_indices().skip(1).find(|(_, c)| *c == '@') {
                    Some((at, _)) => (&alias[..at], &alias[at + 1..]),
                    None => (alias, "*"),
                },
                None => (name.as_str(), range),
            };
            Dependency {
                name: name.clone(),
                package: package.to_owned(),
                range: range.to_owned(),
                optional,
            }
        })
        .collect()
}

impl Dependency {
    fn accepts(&self, version: &str) -> bool {
        match (Range::parse(self.range()), Version::parse(version)) {
            (Ok(range), Ok(version)) => version.satisfies(&range),
            // A tag: any installed version will do.
            _ => !self.range.contains([':', '/']),
        }
    }

    fn range(&self) -> &str {
        if self.range.is_empty() {
            "*"
        } else {
            &self.range
        }
    }

    fn pick<'a>(&self, document: &'a Value) -> Result<&'a Value> {
        let missing = || {
            Error::other(format!(
                "no version of {} matches “{}”",
                self.package, self.range
            ))
        };
        if !is_valid_name(&self.name) || !is_valid_name(&self.package) {
            return Err(Error::other(format!(
                "invalid package name “{}”",
                self.name
            )));
        }
        if self.range.contains([':', '/']) {
            return Err(Error::Unsupported(format!(
                "{} comes from “{}” instead of the npm registry",
                self.name, self.range
            )));
        }
        let versions = document["versions"].as_object().ok_or_else(missing)?;
        if let Some(tagged) = document["dist-tags"][self.range()].as_str() {
            return versions.get(tagged).ok_or_else(missing);
        }
        let range = Range::parse(self.range()).map_err(|_| missing())?;
        let fits = |text: &str| Version::parse(text).is_ok_and(|v| v.satisfies(&range));
        // npm prefers what the author tagged as latest.
        if let Some(latest) = document["dist-tags"]["latest"].as_str()
            && fits(latest)
            && let Some(manifest) = versions.get(latest)
        {
            return Ok(manifest);
        }
        versions
            .iter()
            .filter_map(|(text, manifest)| {
                let version = Version::parse(text).ok()?;
                version
                    .satisfies(&range)
                    .then_some((!is_deprecated(manifest), version, manifest))
            })
            .max_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
            .map(|(_, _, manifest)| manifest)
            .ok_or_else(missing)
    }
}

/// Checks a tarball against the strongest hash the registry lists.
fn verify(data: &[u8], dist: &Value) -> Result<()> {
    let mismatch = || Error::other("the download doesn't match its checksum");
    let listed: Vec<(&str, &str)> = dist["integrity"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|item| item.split('?').next()?.split_once('-'))
        .collect();
    for algorithm in ["sha512", "sha384", "sha256", "sha1"] {
        let hashes: Vec<&str> = listed
            .iter()
            .filter(|(name, _)| *name == algorithm)
            .map(|(_, hash)| *hash)
            .collect();
        if hashes.is_empty() {
            continue;
        }
        let actual = match algorithm {
            "sha512" => sha2::Sha512::digest(data).to_vec(),
            "sha384" => sha2::Sha384::digest(data).to_vec(),
            "sha256" => sha2::Sha256::digest(data).to_vec(),
            _ => sha1::Sha1::digest(data).to_vec(),
        };
        let actual = STANDARD.encode(actual);
        return if hashes.contains(&actual.as_str()) {
            Ok(())
        } else {
            Err(mismatch())
        };
    }
    // Packages from before 2017 may only have this.
    match dist["shasum"].as_str() {
        Some(sum) if hex(&sha1::Sha1::digest(data)).eq_ignore_ascii_case(sum) => Ok(()),
        Some(_) => Err(mismatch()),
        None => Err(Error::other("the registry lists no checksum")),
    }
}

/// Unpacks a tarball without its top folder. Only plain files and folders are created, so nothing
/// can point outside `target`.
fn extract(data: &[u8], target: &Path, unpacked: &AtomicU64, limits: Limits) -> Result<()> {
    let too_large = || Error::other("the package is too large");
    fs::create_dir_all(target)?;
    let mut archive = tar::Archive::new(Capped {
        inner: flate2::read::GzDecoder::new(data),
        total: unpacked,
        limit: limits.bytes,
    });
    let (mut count, mut empty) = (0, true);
    // So that a folder of many files is made only once.
    let mut made = HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        count += 1;
        if count > limits.entries {
            return Err(too_large());
        }
        if !kind.is_file() && !kind.is_dir() {
            // Links, devices and metadata. npm ignores them too.
            continue;
        }
        let path = entry.path()?;
        if path.as_os_str().len() > MAX_PATH {
            return Err(Error::other("the package has a path that is too long"));
        }
        let path = path.into_owned();
        let mut parts = Vec::new();
        for part in path.components() {
            match part {
                Component::Normal(part) if is_safe_part(&part.to_string_lossy()) => {
                    parts.push(part);
                }
                Component::CurDir => {}
                _ => {
                    return Err(Error::other(format!(
                        "the package has an unsafe path: {}",
                        path.display()
                    )));
                }
            }
        }
        let relative: PathBuf = parts.iter().skip(1).collect();
        if relative.as_os_str().is_empty() {
            continue;
        }
        let output = target.join(relative);
        let folder = if kind.is_dir() {
            Some(output.as_path())
        } else {
            output.parent()
        };
        if let Some(folder) = folder
            && !made.contains(folder)
        {
            // The folders on the way that the archive doesn't list count too.
            count += folder
                .ancestors()
                .take_while(|path| *path != target && !made.contains(*path))
                .skip(usize::from(kind.is_dir()))
                .count();
            if count > limits.entries {
                return Err(too_large());
            }
            fs::create_dir_all(folder)?;
            let new: Vec<PathBuf> = folder
                .ancestors()
                .take_while(|path| *path != target && !made.contains(*path))
                .map(Path::to_owned)
                .collect();
            made.extend(new);
        }
        if kind.is_dir() {
            continue;
        }
        empty = false;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            let executable = entry.header().mode().unwrap_or(0) & 0o111 != 0;
            let mode = if executable { 0o755 } else { 0o644 };
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        }
        let mut file = options.open(&output)?;
        std::io::copy(&mut entry, &mut file)?;
        file.flush()?;
    }
    if empty {
        return Err(Error::other("the package is empty"));
    }
    Ok(())
}

/// Windows gives some characters and names a meaning that leaves the folder.
fn is_safe_part(part: &str) -> bool {
    !cfg!(windows) || {
        let stem = part.split('.').next().unwrap_or_default();
        let reserved = ["con", "prn", "aux", "nul"];
        !part.contains([':', '\\', '<', '>', '"', '|', '?', '*'])
            && !part.ends_with(['.', ' '])
            && !reserved.contains(&stem.to_ascii_lowercase().as_str())
    }
}

/// Runs `work` for every item on a few threads and keeps the order.
pub fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(PARALLEL) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    *results[index].lock().unwrap() = Some(work(item));
                }
            });
        }
    });
    results
        .into_iter()
        .filter_map(|result| result.into_inner().unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_names() {
        for name in ["kap-imgur", "@azure/storage-blob", "JSONStream", "a.b_c"] {
            assert!(is_valid_name(name), "{name}");
        }
        for name in [
            "",
            "..",
            "../x",
            "a/b",
            "@a",
            "@../x",
            ".bin",
            "node_modules",
            "a b",
            "a%2f",
        ] {
            assert!(!is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn picks_versions() {
        let document = json!({
            "dist-tags": {"latest": "2.1.0", "next": "3.0.0-beta.1"},
            "versions": {
                "1.0.0": {"version": "1.0.0"},
                "1.9.0": {"version": "1.9.0"},
                "1.10.0": {"version": "1.10.0"},
                "1.11.0": {"version": "1.11.0", "deprecated": "broken"},
                "2.1.0": {"version": "2.1.0"},
                "2.2.0": {"version": "2.2.0"},
                "3.0.0-beta.1": {"version": "3.0.0-beta.1"},
            },
        });
        let pick = |range: &str| {
            let manifest = json!({"dependencies": {"x": range}});
            let dependency = dependencies(&manifest).remove(0);
            dependency.pick(&document).map(|m| text(m, "version")).ok()
        };
        assert_eq!(pick("^1.0.0").unwrap(), "1.10.0");
        assert_eq!(pick("").unwrap(), "2.1.0");
        assert_eq!(pick(">=2").unwrap(), "2.1.0");
        assert_eq!(pick("next").unwrap(), "3.0.0-beta.1");
        assert_eq!(pick("1.9.0 || 5").unwrap(), "1.9.0");
        assert_eq!(pick("^4"), None);
        assert_eq!(pick("github:a/b"), None);
        assert_eq!(pick("npm:y@~1.9").unwrap(), "1.9.0");
    }

    #[test]
    fn sorts_dependencies() {
        let found = dependencies(&json!({
            "dependencies": {"a": "1", "b": "npm:@s/c@^2", "d": "1", "e": "1"},
            "optionalDependencies": {"d": "1"},
            "bundledDependencies": ["e"],
        }));
        let found: Vec<_> = found
            .iter()
            .map(|d| {
                (
                    d.name.as_str(),
                    d.package.as_str(),
                    d.range.as_str(),
                    d.optional,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("a", "a", "1", false),
                ("b", "@s/c", "^2", false),
                ("d", "d", "1", true)
            ]
        );
    }

    #[test]
    fn verifies_checksums() {
        let sha512 = STANDARD.encode(sha2::Sha512::digest(b"data"));
        let sha1 = STANDARD.encode(sha1::Sha1::digest(b"data"));
        let good = json!({"integrity": format!("sha1-wrong sha512-{sha512}")});
        assert!(verify(b"data", &good).is_ok());
        assert!(verify(b"tampered", &good).is_err());
        // A weaker match must not hide a stronger mismatch.
        assert!(
            verify(
                b"data",
                &json!({"integrity": format!("sha512-wrong sha1-{sha1}")})
            )
            .is_err()
        );
        assert!(
            verify(
                b"data",
                &json!({"shasum": hex(&sha1::Sha1::digest(b"data"))})
            )
            .is_ok()
        );
        assert!(verify(b"data", &json!({})).is_err());
    }

    fn tarball(entries: &[(&str, tar::EntryType, &str)]) -> Vec<u8> {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(gzip);
        for (path, kind, content) in entries {
            // Long names are only read from GNU and ustar headers.
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_entry_type(*kind);
            header.set_mode(0o777);
            if kind.is_symlink() {
                header.set_link_name(content).unwrap();
                header.set_size(0);
                header.set_cksum();
                builder.append(&header, &b""[..]).unwrap();
            } else {
                header.set_size(content.len() as u64);
                header.set_cksum();
                builder.append(&header, content.as_bytes()).unwrap();
            }
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_only_inside_the_target() {
        use tar::EntryType::{Regular, Symlink};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let run = |entries: &[(&str, tar::EntryType, &str)]| {
            extract(
                &tarball(entries),
                &target,
                &Default::default(),
                UNPACK_LIMITS,
            )
        };
        run(&[
            ("package/lib/a.js", Regular, "1"),
            ("package/link", Symlink, "../.."),
            ("package/link/b.js", Regular, "2"),
        ])
        .unwrap();
        assert_eq!(fs::read_to_string(target.join("lib/a.js")).unwrap(), "1");
        assert!(fs::symlink_metadata(target.join("link")).unwrap().is_dir());
        assert!(run(&[("package/../../evil.js", Regular, "x")]).is_err());
        assert!(run(&[("/abs.js", Regular, "x")]).is_err());
        assert!(!dir.path().join("evil.js").exists());
    }

    const LOW: Limits = Limits {
        bytes: 16 << 10,
        entries: 8,
    };

    /// Unpacks with low limits and returns why it stopped.
    fn refused(entries: &[(&str, tar::EntryType, &str)]) -> String {
        let dir = tempfile::tempdir().unwrap();
        extract(&tarball(entries), dir.path(), &Default::default(), LOW)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn caps_decompressed_bytes() {
        use tar::EntryType::{Char, GNULongLink, GNULongName, Regular, XGlobalHeader, XHeader};
        let big = "a".repeat(64 << 10);
        let file = ("package/a", Regular, "1");
        // Kinds that the reader collects, ones that are skipped, and plain contents.
        for kind in [
            GNULongName,
            GNULongLink,
            XHeader,
            XGlobalHeader,
            Char,
            Regular,
        ] {
            let error = refused(&[("package/big", kind, &big), file]);
            assert!(error.contains("too large"), "{kind:?}: {error}");
        }
        // Only headers and padding: 6 * 1 KiB per tarball, and the limit is for all of them.
        let entries: Vec<_> = (0..6).map(|_| file).collect();
        let total = AtomicU64::new(0);
        let dir = tempfile::tempdir().unwrap();
        let run = || extract(&tarball(&entries), dir.path(), &total, LOW);
        run().unwrap();
        run().unwrap();
        let error = run().unwrap_err().to_string();
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn counts_every_entry_and_folder() {
        use tar::EntryType::{Directory, Regular, Symlink};
        let file = ("package/a", Regular, "1");
        for kind in [Directory, Symlink, Regular] {
            let link = if kind.is_symlink() { "a" } else { "" };
            let mut entries = vec![("package/x", kind, link); LOW.entries];
            entries.push(file);
            let error = refused(&entries);
            assert!(error.contains("too large"), "{kind:?}: {error}");
        }
        // Folders that are only implied.
        let error = refused(&[("package/1/2/3/4/5/6/7/8/a", Regular, "1")]);
        assert!(error.contains("too large"), "{error}");
        let dir = tempfile::tempdir().unwrap();
        let fits = tarball(&[
            ("package/1/2/3/4/a", Regular, "1"),
            ("package/1/2/3/4/b", Regular, "1"),
            ("package/1/2", Directory, ""),
        ]);
        extract(&fits, dir.path(), &Default::default(), LOW).unwrap();
    }
}
