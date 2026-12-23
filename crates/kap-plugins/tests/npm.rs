//! Installs from a local registry, and (ignored) from the real one.

mod common;

use base64::{Engine, prelude::BASE64_STANDARD};
use common::*;
use kap_core::CancelToken;
use kap_plugins::ServiceKind;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::Write,
    sync::{Arc, Mutex},
};

struct Package {
    manifest: Value,
    tarball: Vec<u8>,
}

fn package(manifest: Value, code: &str) -> Package {
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let text = manifest.to_string();
    for (path, text) in [
        ("package/package.json", text.as_str()),
        ("package/index.js", code),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        archive
            .append_data(&mut header, path, text.as_bytes())
            .unwrap();
    }
    let mut gzip = archive.into_inner().unwrap();
    gzip.flush().unwrap();
    Package {
        manifest,
        tarball: gzip.finish().unwrap(),
    }
}

/// Versions of one package must be in ascending order.
fn registry(packages: Arc<Mutex<Vec<Package>>>) -> Server {
    let address = Arc::new(Mutex::new(String::new()));
    let base = address.clone();
    let server = Server::new(move |request| {
        let packages = packages.lock().unwrap();
        let path = request
            .path
            .trim_start_matches('/')
            .replace("%2f", "/")
            .replace("%2F", "/");
        let manifest = |package: &Package| {
            let mut manifest = package.manifest.clone();
            let (name, version) = (&manifest["name"], &manifest["version"]);
            let url = format!(
                "{}/tar/{}/{}",
                base.lock().unwrap(),
                name.as_str().unwrap(),
                version.as_str().unwrap()
            );
            let hash = BASE64_STANDARD.encode(Sha512::digest(&package.tarball));
            let broken = manifest.get("broken").is_some();
            let hash = if broken {
                hash.replace(|c: char| c.is_ascii_digit(), "z")
            } else {
                hash
            };
            manifest["dist"] = json!({"tarball": url, "integrity": format!("sha512-{hash}")});
            manifest
        };
        if path.starts_with("-/v1/search") {
            let names: std::collections::BTreeSet<_> = packages
                .iter()
                .filter_map(|p| p.manifest["name"].as_str())
                .collect();
            let objects: Vec<_> = names
                .iter()
                .map(|n| json!({"package": {"name": n}}))
                .collect();
            return ok(json!({"objects": objects}).to_string());
        }
        if let Some(path) = path.strip_prefix("tar/") {
            let found = packages.iter().find(|p| {
                let (name, version) = (&p.manifest["name"], &p.manifest["version"]);
                path == format!("{}/{}", name.as_str().unwrap(), version.as_str().unwrap())
            });
            let found = found.unwrap();
            if found.manifest.get("stalls").is_some() {
                return (1, "", vec![], vec![]);
            }
            return ok(found.tarball.clone());
        }
        let name = path.strip_suffix("/latest").unwrap_or(&path);
        let versions: Vec<_> = packages
            .iter()
            .filter(|p| p.manifest["name"] == name)
            .map(manifest)
            .collect();
        let Some(latest) = versions.last() else {
            return (404, "Not Found", vec![], b"{}".to_vec());
        };
        if path.ends_with("/latest") {
            return ok(latest.to_string());
        }
        let all: serde_json::Map<_, _> = versions
            .iter()
            .map(|v| (v["version"].as_str().unwrap().to_owned(), v.clone()))
            .collect();
        ok(
            json!({"name": name, "dist-tags": {"latest": latest["version"]}, "versions": all})
                .to_string(),
        )
    });
    *address.lock().unwrap() = server.url.clone();
    server
}

const PLUGIN: &str = r#"
const nested = require('@scope/a');
exports.shareServices = [{title: 'Go', formats: ['gif'], action: context => context.notify(`VERSION ${nested} ${require('b')}`)}];
exports.didInstall = config => { config.set('installed', true); };
exports.willUninstall = () => { require('electron').clipboard.writeText('bye'); };
"#;

fn plugin(version: &str, extra: Value) -> Package {
    let mut manifest = json!({
        "name": "kap-local", "version": version, "description": "Local",
        "keywords": ["kap-plugin"],
        "dependencies": {"@scope/a": "^1.0.0", "b": "1"},
        "devDependencies": {"never": "1"},
        "scripts": {"postinstall": "touch ran"},
    });
    manifest
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    package(manifest, &PLUGIN.replace("VERSION", version))
}

#[test]
fn installs_updates_and_removes() {
    let packages = Arc::new(Mutex::new(vec![
        package(
            json!({"name": "@scope/a", "version": "1.0.0"}),
            "module.exports = 'old';",
        ),
        package(
            json!({"name": "@scope/a", "version": "1.2.0", "dependencies": {"b": "^2.0.0"}}),
            "module.exports = `a(${require('b')})`;",
        ),
        package(
            json!({"name": "@scope/a", "version": "2.0.0"}),
            "module.exports = 'new';",
        ),
        package(
            json!({"name": "b", "version": "1.5.0"}),
            "module.exports = 'b1';",
        ),
        package(
            json!({"name": "b", "version": "2.1.0"}),
            "module.exports = 'b2';",
        ),
        plugin("1.0.0", json!({})),
    ]));
    let server = registry(packages.clone());
    let fixture = Fixture::with_registry(&server.url);
    let plugins = &fixture.plugins;

    let found = plugins.search().unwrap();
    assert_eq!(found.len(), 1);
    assert!(!found[0].installed);
    let info = plugins.install("kap-local").unwrap();
    assert_eq!((info.version.as_str(), &info.problem), ("1.0.0", &None));
    assert_eq!(info.services[0].kind, ServiceKind::Share);
    assert_eq!(plugins.config("kap-local").unwrap()["installed"], true);
    let run = || {
        let (result, _) = fixture.run_share("kap-local", "Go", CancelToken::new());
        result.unwrap();
        fixture.host.calls().pop().unwrap()
    };
    assert_eq!(run(), "notify local: 1.0.0 a(b2) b1");

    // Neither a broken download nor a broken plugin replaces it.
    packages
        .lock()
        .unwrap()
        .push(plugin("1.1.0", json!({"broken": true})));
    let error = plugins.install("kap-local").unwrap_err().to_string();
    assert!(error.contains("checksum"), "{error}");
    packages
        .lock()
        .unwrap()
        .push(plugin("1.2.0", json!({"dependencies": {"b": "1"}})));
    let error = plugins.install("kap-local").unwrap_err().to_string();
    assert!(error.contains("missing module"), "{error}");
    packages
        .lock()
        .unwrap()
        .push(plugin("1.3.0", json!({"kap": {"version": ">=50"}})));
    assert!(plugins.install("kap-local").is_err());
    packages
        .lock()
        .unwrap()
        .push(plugin("1.4.0", json!({"dependencies": {"nowhere": "1"}})));
    assert!(plugins.install("kap-local").is_err());
    assert_eq!(run(), "notify local: 1.0.0 a(b2) b1");

    packages.lock().unwrap().push(plugin("2.0.0", json!({})));
    let found = plugins.search().unwrap();
    assert!(found[0].installed);
    assert_eq!(found[0].version, "1.0.0");
    assert_eq!(found[0].latest_version.as_deref(), Some("2.0.0"));
    assert_eq!(plugins.install("kap-local").unwrap().version, "2.0.0");
    assert_eq!(run(), "notify local: 2.0.0 a(b2) b1");

    // Nothing but the plugin and its settings is left.
    let dir = fixture.dir.path().join("plugins");
    let left = |path: &str| fs::read_dir(dir.join(path)).unwrap().count();
    assert_eq!((left("installed"), left("previous"), left("")), (1, 0, 3));
    assert!(!dir.join("installed/kap-local/node_modules/never").exists());

    plugins.uninstall("kap-local").unwrap();
    assert_eq!(fixture.host.calls().last().unwrap(), "copy bye");
    assert!(plugins.installed().is_empty());
    assert_eq!((left("installed"), left("config")), (0, 0));
    assert!(plugins.uninstall("kap-local").is_err());
    assert!(plugins.install("../evil").is_err());
    for request in server.received() {
        assert_eq!(request.headers["user-agent"], "npm-client");
        assert!(!request.headers.contains_key("cookie"));
    }
}

/// Tarballs download while the tree resolves, so a failure to resolve has to stop them.
#[test]
fn stops_downloads_when_a_dependency_is_missing() {
    let packages = Arc::new(Mutex::new(vec![
        package(
            json!({"name": "slow", "version": "1.0.0", "stalls": true}),
            "",
        ),
        package(
            json!({"name": "c", "version": "1.0.0", "dependencies": {"nowhere": "1"}}),
            "",
        ),
        plugin("1.0.0", json!({"dependencies": {"slow": "1", "c": "1"}})),
    ]));
    let server = registry(packages);
    let fixture = Fixture::with_registry(&server.url);
    let start = std::time::Instant::now();
    let error = fixture
        .plugins
        .install("kap-local")
        .unwrap_err()
        .to_string();
    assert!(error.contains("nowhere"), "{error}");
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert!(fixture.plugins.installed().is_empty());
}

/// Downloads real plugins and loads them. Runs their module code and install hooks, but none
/// of their services.
#[test]
#[ignore = "needs the npm registry"]
fn published_plugins() {
    let fixture = Fixture::with_registry("https://registry.npmjs.org");
    let mut names: Vec<String> = [
        "kap-imgur",
        "kap-giphy",
        "kap-streamable",
        "kap-s3",
        "kap-dropbox",
        "kap-gifski",
        "kap-do-not-disturb",
        "kap-hide-desktop-icons",
    ]
    .map(String::from)
    .to_vec();
    if std::env::var_os("KAP_ALL_PLUGINS").is_some() {
        for plugin in fixture.plugins.search().unwrap() {
            if !names.contains(&plugin.name) {
                names.push(plugin.name);
            }
        }
    }
    let mut loaded = 0;
    for name in &names {
        match fixture.plugins.install(name) {
            Ok(info) => {
                loaded += 1;
                let services: Vec<_> = info
                    .services
                    .iter()
                    .map(|s| format!("{:?} “{}” ({} settings)", s.kind, s.title, s.config.len()))
                    .collect();
                println!("OK   {name} {}: {}", info.version, services.join(", "));
            }
            Err(error) => println!("FAIL {name}: {error}"),
        }
    }
    println!("{loaded} of {} load", names.len());
    assert!(loaded > 0);
}

/// Uploads a file to a local server with the libraries that published plugins use: takes a
/// plugin's installed tree and replaces only the plugin's own code.
#[test]
#[ignore = "needs the npm registry"]
fn published_libraries() {
    let server = Server::new(|request| {
        let headers = vec![
            ("ETag".to_owned(), "\"tag\"".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ];
        let status = if request.path.contains("azure") {
            201
        } else {
            200
        };
        let body: &[u8] = if request.path.contains("/s3/") {
            b""
        } else {
            br#"{"url": "https://done"}"#
        };
        (status, "OK", headers, body.to_vec())
    });
    let cases = [
        (
            "kap-s3",
            r#"
            const S3 = require('aws-sdk/clients/s3');
            const s3 = new S3({endpoint: 'URL', s3ForcePathStyle: true, region: 'us-east-1', accessKeyId: 'a', secretAccessKey: 'b'});
            const upload = s3.upload({Bucket: 's3', Key: 'x.gif', Body: fs.createReadStream(path), ACL: 'public-read'});
            const result = await upload.promise();
            if (!result.Location.endsWith('/s3/x.gif')) throw new Error(result.Location);
            "#,
        ),
        (
            "kap-azure",
            r#"
            const {BlobServiceClient, StorageSharedKeyCredential} = require('@azure/storage-blob');
            const client = new BlobServiceClient('URL/azure', new StorageSharedKeyCredential('azure', 'a2V5'));
            await client.getContainerClient('c').getBlockBlobClient('x.gif').uploadFile(path);
            "#,
        ),
        (
            "kap-cloudinary",
            r#"
            const cloudinary = require('cloudinary').v2;
            cloudinary.config({cloud_name: 'cloud', api_key: 'a', api_secret: 'b', upload_prefix: 'URL'});
            const result = await cloudinary.uploader.upload(path);
            if (result.url !== 'https://done') throw new Error(JSON.stringify(result));
            "#,
        ),
        (
            "kap-streamable",
            r#"
            const FormData = require('form-data');
            const form = new FormData();
            form.append('file', fs.createReadStream(path));
            const {body} = await context.request('URL/form', {method: 'post', body: form, auth: 'me:pw', json: false});
            if (JSON.parse(body).url !== 'https://done') throw new Error(body);
            "#,
        ),
        (
            "kap-youtube",
            r#"
            const request = require('request');
            const body = await new Promise((resolve, reject) => {
              const formData = {file: fs.createReadStream(path)};
              request.post({url: 'URL/request', formData, json: true}, (error, _, body) => error ? reject(error) : resolve(body));
            });
            if (body.url !== 'https://done') throw new Error(JSON.stringify(body));
            "#,
        ),
        (
            "kap-hide-desktop-icons",
            r#"
            const {default: got} = require('got');
            const {url} = await got.put('URL/got', {body: fs.createReadStream(path)}).json();
            if (url !== 'https://done') throw new Error(url);
            const execa = require('execa');
            const {stdout} = await execa(process.platform === 'win32' ? 'hostname' : 'echo', process.platform === 'win32' ? [] : ['hello']);
            if (!stdout) throw new Error('no output');
            await context.request.post('URL/execa', {body: fs.createReadStream(path)});
            "#,
        ),
    ];
    let mut failures = Vec::new();
    for (name, code) in cases {
        let fixture = Fixture::with_registry("https://registry.npmjs.org");
        if let Err(error) = fixture.plugins.install(name) {
            failures.push(format!("{name}: {error}"));
            continue;
        }
        let tree = fixture
            .dir
            .path()
            .join("plugins/installed")
            .join(name)
            .join("node_modules");
        // Another name, so that nothing of the loaded plugin is reused.
        let dev = fixture.dir.path().join("plugins/dev/kap-probe");
        fs::create_dir_all(&dev).unwrap();
        fs::rename(tree, dev.join("node_modules")).unwrap();
        let code = format!(
            "const fs = require('fs'); exports.shareServices = [{{title: 'Probe', formats: ['gif'], action: async context => {{ const path = await context.filePath();\n{}\n}}}}];",
            code.replace("URL", &server.url)
        );
        fixture.plugin("kap-probe", &[("index.js", &code)]);
        let before = server.received().len();
        let (result, _) = fixture.run_share("kap-probe", "Probe", CancelToken::new());
        let arrived = server.received()[before..]
            .iter()
            .any(|r| r.body.windows(11).any(|part| part == b"data of gif"));
        match result {
            Ok(()) if arrived => println!("OK   {name}"),
            Ok(()) => failures.push(format!("{name}: the file did not arrive")),
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
