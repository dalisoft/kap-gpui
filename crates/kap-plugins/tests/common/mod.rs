//! A recording host, fixture plugins and a small HTTP server.
#![allow(dead_code)]

use kap_core::{CancelToken, Format, Progress};
use kap_plugins::{EditRequest, Host, PluginManager, ShareRequest};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct TestHost(Mutex<Vec<String>>);

impl TestHost {
    fn push(&self, text: String) {
        self.0.lock().unwrap().push(text);
    }
    pub fn calls(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl Host for TestHost {
    fn copy_to_clipboard(&self, text: &str) {
        self.push(format!("copy {text}"));
    }
    fn notify(&self, title: &str, body: &str) {
        self.push(format!("notify {title}: {body}"));
    }
    fn open_url(&self, url: &str) {
        self.push(format!("open {url}"));
    }
    fn reveal(&self, path: &Path) {
        self.push(format!("reveal {}", path.display()));
    }
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub host: Arc<TestHost>,
    pub plugins: PluginManager,
}

struct Logger;
impl log::Log for Logger {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if record.target().starts_with("kap_plugins") {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_registry("http://127.0.0.1:1")
    }

    pub fn with_registry(registry: &str) -> Self {
        let _ = log::set_logger(&Logger);
        log::set_max_level(log::LevelFilter::Debug);
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(TestHost::default());
        let plugins =
            PluginManager::with_registry(dir.path().join("plugins"), host.clone(), registry);
        Self { dir, host, plugins }
    }

    /// Writes a plugin under development.
    pub fn plugin(&self, name: &str, files: &[(&str, &str)]) {
        let root = self.dir.path().join("plugins/dev").join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("package.json"),
            format!(r#"{{"name": "{name}", "version": "1.0.0", "description": "Fixture"}}"#),
        )
        .unwrap();
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    pub fn share(&self, code: &str) -> (kap_core::Result<()>, Vec<Progress>) {
        self.share_with(code, CancelToken::new())
    }

    /// Runs `code` as the body of a share action, with `context` in scope.
    pub fn share_with(
        &self,
        code: &str,
        cancel: CancelToken,
    ) -> (kap_core::Result<()>, Vec<Progress>) {
        self.plugin(
            "kap-test",
            &[(
                "index.js",
                &format!(
                    "'use strict';\nconst assert = require('assert');\nexports.shareServices = [{{title: 'Test', formats: ['gif', 'mp4'], action: async context => {{\n{code}\n}}}}];"
                ),
            )],
        );
        self.run_share("kap-test", "Test", cancel)
    }

    pub fn run_share(
        &self,
        plugin: &str,
        service: &str,
        cancel: CancelToken,
    ) -> (kap_core::Result<()>, Vec<Progress>) {
        let progress = Arc::new(Mutex::new(Vec::new()));
        let seen = progress.clone();
        let dir = self.dir.path().to_owned();
        let request = ShareRequest {
            format: Format::Gif,
            default_file_name: "Kapture".into(),
            file_path: Arc::new(move |format| {
                let format = format.unwrap_or(Format::Gif);
                let path = dir.join(format!("export.{}", format.extension()));
                fs::write(&path, format!("data of {}", format.id()))?;
                Ok(path)
            }),
            progress: Arc::new(move |progress| seen.lock().unwrap().push(progress)),
            cancel,
        };
        let result = self.plugins.share(plugin, service, request);
        let progress = progress.lock().unwrap().clone();
        (result, progress)
    }

    pub fn edit_request(&self, cancel: CancelToken) -> EditRequest {
        let input = self.dir.path().join("input.mp4");
        fs::write(&input, "input").unwrap();
        EditRequest {
            input,
            output: self.dir.path().join("output.mp4"),
            width: 640,
            height: 480,
            format: Format::Gif,
            fps: 30,
            duration: 2.5,
            is_muted: true,
            loops: true,
            convert: Arc::new(|args, text| {
                assert_eq!(text, "Reversing");
                fs::copy(&args[1], args.last().unwrap())?;
                Ok(())
            }),
            progress: Arc::new(|_| {}),
            cancel,
        }
    }
}

pub fn wait_for(what: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone, Debug)]
pub struct Received {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub struct Server {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Received>>>,
}

pub type Reply = (u16, &'static str, Vec<(String, String)>, Vec<u8>);

impl Server {
    /// Status 0 closes the connection, 1 never answers.
    pub fn new(reply: impl Fn(&Received) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let reply = Arc::new(reply);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, reply) = (seen.clone(), reply.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    while let Some(request) = read_request(&mut reader) {
                        seen.lock().unwrap().push(request.clone());
                        let (status, text, headers, body) = reply(&request);
                        if status == 0 {
                            return;
                        }
                        if status == 1 {
                            // Ends when the client closes the connection.
                            let _ = reader.read(&mut [0]);
                            return;
                        }
                        let mut head = format!("HTTP/1.1 {status} {text}\r\n");
                        for (name, value) in headers {
                            head.push_str(&format!("{name}: {value}\r\n"));
                        }
                        head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                        let stream = reader.get_mut();
                        if stream.write_all(head.as_bytes()).is_err()
                            || stream.write_all(&body).is_err()
                        {
                            return;
                        }
                    }
                });
            }
        });
        Self { url, requests }
    }

    pub fn received(&self) -> Vec<Received> {
        self.requests.lock().unwrap().clone()
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Received> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        headers.insert(name.to_lowercase(), value.to_owned());
    }
    let mut body = Vec::new();
    if let Some(length) = headers.get("content-length") {
        body.resize(length.parse().ok()?, 0);
        reader.read_exact(&mut body).ok()?;
    } else if headers.contains_key("transfer-encoding") {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).ok()?;
            let size = usize::from_str_radix(size.trim(), 16).ok()?;
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk).ok()?;
            if size == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..size]);
        }
    }
    Some(Received {
        method,
        path,
        headers,
        body,
    })
}

pub fn ok(body: impl Into<Vec<u8>>) -> Reply {
    (200, "OK", Vec::new(), body.into())
}

pub fn path(path: &Path) -> PathBuf {
    path.to_owned()
}
