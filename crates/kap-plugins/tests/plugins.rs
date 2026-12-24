//! Runs fixture plugins of every kind against a local server.

mod common;

use common::*;
use kap_core::{CancelToken, CaptureOptions, Error, Rect};
use kap_plugins::{RecordHook, ServiceKind};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

fn check(code: &str) -> Fixture {
    let fixture = Fixture::new();
    fixture.share(code).0.unwrap();
    fixture
}

fn capture() -> CaptureOptions {
    CaptureOptions {
        display_id: 7,
        crop: Some(Rect {
            x: 1.0,
            y: 2.0,
            width: 30.0,
            height: 40.0,
        }),
        fps: 60,
        show_cursor: true,
        highlight_clicks: false,
        audio_input: Some("mic".into()),
        output: "out.mp4".into(),
    }
}

#[test]
fn share_context() {
    let fixture = Fixture::new();
    let (result, progress) = fixture.share(
        r#"
        assert.strictEqual(context.format, 'gif');
        assert.strictEqual(context.prettyFormat, 'GIF');
        assert.strictEqual(context.defaultFileName, 'Kapture.gif');
        const fs = require('fs');
        assert.strictEqual(fs.readFileSync(await context.filePath(), 'utf8'), 'data of gif');
        const mp4 = await context.filePath({fileType: 'mp4'});
        assert.strictEqual(require('path').extname(mp4), '.mp4');
        assert.strictEqual(fs.readFileSync(mp4).toString(), 'data of mp4');
        await assert.rejects(context.filePath({fileType: 'avi'}), /Unknown fileType/);
        context.setProgress('Uploading…', 0.5);
        context.setProgress('Done');
        context.copyToClipboard('link');
        context.notify('Finished');
        const {shell, clipboard, Notification} = require('electron');
        await shell.openExternal('https://example.com');
        clipboard.writeText('again');
        new Notification({title: 'T', body: 'B'}).show();
        "#,
    );
    result.unwrap();
    let progress: Vec<_> = progress
        .into_iter()
        .map(|p| (p.label, p.fraction))
        .collect();
    assert_eq!(
        progress,
        [("Uploading…".into(), Some(0.5)), ("Done".into(), None)]
    );
    assert_eq!(
        fixture.host.calls(),
        [
            "copy link",
            "notify test: Finished",
            "open https://example.com",
            "copy again",
            "notify T: B"
        ]
    );
}

#[test]
fn describes_services_and_config() {
    let fixture = Fixture::new();
    fixture.plugin(
        "kap-config",
        &[(
            "index.js",
            r#"
            const config = {
              zKey: {title: 'Key', type: 'string', minLength: 3, default: '', required: true},
              aMode: {title: 'Mode', enum: ['x', 'y'], default: 'x'},
              token: {title: 'Token', type: 'string'}
            };
            const action = context => {
              const {config} = context;
              if (config.get('zKey') !== 'long enough' || config.get('aMode') !== 'x') throw new Error('bad config');
              if (config.has('token') || config.get('token', 'none') !== 'none') throw new Error('bad default');
              let changes = 0;
              config.onDidChange('token', (after, before) => { if (after === 'abc' && before === undefined) changes++; });
              config.set('token', 'abc');
              config.set({'nested.value': 1, other: true});
              if (config.store.nested.value !== 1 || config.get('nested.value') !== 1) throw new Error('bad nesting');
              config.delete('other');
              if (changes !== 1 || config.size !== 4) throw new Error('bad changes');
              context.openConfigFile();
            };
            exports.shareServices = [{title: 'Upload', formats: ['gif', 'mp4', 'nope'], action, config, configDescription: 'Help'}];
            exports.didConfigChange = (after, before, config) => {
              if (before.zKey === '') config.set('changed', after.zKey);
            };
            "#,
        )],
    );
    let plugins = fixture.plugins.installed();
    let info = &plugins[0];
    assert_eq!(
        (info.pretty_name.as_str(), &info.problem),
        ("config", &None)
    );
    let service = &info.services[0];
    assert_eq!(service.kind, ServiceKind::Share);
    assert_eq!(service.formats.len(), 2);
    assert_eq!(service.config_description.as_deref(), Some("Help"));
    let keys: Vec<_> = service.config.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["zKey", "aMode", "token"]);

    let plugins = &fixture.plugins;
    assert!(!plugins.is_configured("kap-config", "Upload"));
    let set = |key: &str, value| plugins.set_config("kap-config", key, value);
    let error = set("zKey", json!("ab")).unwrap_err().to_string();
    assert!(error.starts_with("Key: "), "{error}");
    assert!(set("aMode", json!("z")).is_err());
    assert!(set("unknown", json!(1)).is_err());
    set("zKey", json!("long enough")).unwrap();
    assert!(plugins.is_configured("kap-config", "Upload"));
    wait_for("didConfigChange", || {
        plugins.config("kap-config").unwrap().get("changed") == Some(&json!("long enough"))
    });
    set("aMode", json!("y")).unwrap();
    set("aMode", json!(null)).unwrap();
    assert_eq!(plugins.config("kap-config").unwrap()["aMode"], "x");

    fs::write(
        plugins.config_file("kap-config"),
        r#"{"zKey": "long enough"}"#,
    )
    .unwrap();
    fixture
        .run_share("kap-config", "Upload", CancelToken::new())
        .0
        .unwrap();
    let config = plugins.config("kap-config").unwrap();
    assert_eq!(config["token"], "abc");
    assert_eq!(config["nested"], json!({"value": 1}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let data = fs::metadata(plugins.config_file("kap-config")).unwrap();
        assert_eq!(data.permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn runs_esm_and_typescript() {
    let fixture = Fixture::new();
    fixture.plugin(
        "kap-esm",
        &[
            ("package.json", r#"{"name": "kap-esm", "version": "2.0.0", "type": "module", "exports": "./src/main.js"}"#),
            (
                "src/main.js",
                r#"
                import fs, {readFileSync as read} from 'node:fs';
                import * as helper from './helper.js';
                import legacy, {named} from '../legacy.cjs';
                export {later} from './helper.js';
                let count = 0;
                const action = async context => {
                  const {default: lazy} = await import('./lazy.js');
                  const file = await context.filePath();
                  helper.increase();
                  const parts = [read(file, 'utf8') === fs.readFileSync(file, 'utf8'), helper.count, legacy.named, named(), lazy, import.meta.url.startsWith('file://')];
                  context.notify(parts.join(' '));
                };
                export const shareServices = [{title: 'ESM', formats: ['gif'], action}];
                "#,
            ),
            ("src/helper.js", "export let count = 1;\nexport function increase() { count++; }\nexport const later = 1;"),
            ("src/lazy.js", "export default 'lazy';"),
            ("legacy.cjs", "exports.named = function () { return this === undefined || this === exports ? 'this' : 'none'; };"),
        ],
    );
    fixture.plugin(
        "kap-ts",
        &[
            ("package.json", r#"{"name": "kap-ts", "version": "1.0.0", "main": "index.ts"}"#),
            (
                "index.ts",
                r#"
                import type {Missing} from 'only-types';
                import path from 'path';
                import {Kind} from './kind';
                interface Context { notify(text: string): void }
                class Store<T> { constructor(private readonly value: T) {} get(): T { return this.value; } }
                const action = async (context: Context): Promise<void> => {
                  context.notify(`${new Store<Kind>(Kind.B).get()} ${path.basename('/a/b')}`);
                };
                export const shareServices = [{title: 'TS', formats: ['gif'] as const, action}];
                "#,
            ),
            ("kind.ts", "export enum Kind { A, B = 5 }"),
        ],
    );
    for (plugin, service) in [("kap-esm", "ESM"), ("kap-ts", "TS")] {
        let problem = &fixture.plugins.installed();
        assert!(problem.iter().all(|p| p.problem.is_none()), "{problem:?}");
        fixture
            .run_share(plugin, service, CancelToken::new())
            .0
            .unwrap();
    }
    let calls = fixture.host.calls();
    assert!(
        calls[0].starts_with("notify esm: true 2 function"),
        "{calls:?}"
    );
    assert!(calls[0].ends_with("lazy true"), "{calls:?}");
    assert_eq!(calls[1], "notify ts: 5 b");
}

#[test]
fn reports_errors_with_stack() {
    let fixture = Fixture::new();
    let (result, _) =
        fixture.share("const explode = () => { throw new TypeError('no luck'); };\nexplode();");
    let error = result.unwrap_err().to_string();
    assert!(error.starts_with("TypeError: no luck\n"), "{error}");
    assert!(
        error.contains("explode") && error.contains("index.js:4"),
        "{error}"
    );

    let (result, _) = fixture
        .share("setTimeout(() => { throw new Error('later'); }, 1); await new Promise(() => {});");
    assert!(result.unwrap_err().to_string().starts_with("Error: later"));
    let (result, _) = fixture.share("await new Promise(() => {});");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("without finishing")
    );
    let (result, _) = fixture.share("const deep = () => deep() + 1; deep();");
    assert!(result.unwrap_err().to_string().contains("stack"));
    let (result, _) = fixture.share("throw 'text';");
    assert_eq!(result.unwrap_err().to_string(), "text");
    let missing = fixture.plugins.share(
        "kap-test",
        "Nope",
        kap_plugins::ShareRequest {
            format: kap_core::Format::Gif,
            default_file_name: String::new(),
            file_path: std::sync::Arc::new(|_| Err(Error::Canceled)),
            progress: std::sync::Arc::new(|_| {}),
            cancel: CancelToken::new(),
        },
    );
    assert!(missing.unwrap_err().to_string().contains("no service"));
}

fn cancel_after(delay: u64) -> CancelToken {
    let cancel = CancelToken::new();
    let later = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(delay));
        later.cancel();
    });
    cancel
}

#[test]
fn cancel_stops_everything() {
    let server = Server::new(|_| (1, "", vec![], vec![]));
    let request = format!("await context.request('{}');", server.url);
    for code in [
        "for (;;) {}",
        "for (;;) await null;",
        "const loop = () => process.nextTick(loop); loop(); await new Promise(() => {});",
        "try { for (;;) {} } catch {} finally { for (;;) {} }",
        "await new Promise(resolve => setTimeout(resolve, 60000));",
        "require('child_process').execFileSync(process.platform === 'win32' ? 'ping' : 'sleep', process.platform === 'win32' ? ['-n', '60', '127.0.0.1'] : ['60']);",
        "/(a+)+$/.test('a'.repeat(50) + 'b');",
        request.as_str(),
    ] {
        let fixture = Fixture::new();
        let start = Instant::now();
        let (result, _) = fixture.share_with(code, cancel_after(200));
        assert!(matches!(result, Err(Error::Canceled)), "{code}: {result:?}");
        assert!(start.elapsed() < Duration::from_secs(5), "{code}");
    }
}

#[test]
fn cancel_reaches_the_plugin() {
    let fixture = Fixture::new();
    let cancel = CancelToken::new();
    let (later, host) = (cancel.clone(), fixture.host.clone());
    // A busy machine may need long to start the plugin.
    std::thread::spawn(move || {
        while host.calls().is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        later.cancel();
    });
    let (result, _) = fixture.share_with(
        r#"
        const promise = new Promise(() => {});
        const request = context.request('http://127.0.0.1:9/', {retry: 5});
        request.catch(error => context.notify(`${error.name} ${error.isCanceled} ${context.isCanceled}`));
        context.notify('Started');
        await new Promise(resolve => setTimeout(resolve, 10000));
        "#,
        cancel,
    );
    assert!(result.unwrap_err().is_canceled());
    assert_eq!(
        fixture.host.calls(),
        ["notify test: Started", "notify test: CancelError true true"]
    );

    // The plugin cancels by itself.
    let fixture = Fixture::new();
    let cancel = CancelToken::new();
    let (result, _) = fixture.share_with(
        "context.notify('Not possible'); context.cancel(); return;",
        cancel.clone(),
    );
    assert!(result.unwrap_err().is_canceled());
    assert!(cancel.is_canceled());
}

#[test]
fn requests_like_got() {
    let server = Server::new(|request| {
        let header = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
        match request.path.as_str() {
            "/json" => ok(r#"{"a": 1}"#),
            "/gzip" => {
                // gzip of "hello"
                let body = [
                    31, 139, 8, 0, 0, 0, 0, 0, 0, 3, 203, 72, 205, 201, 201, 7, 0, 134, 166, 16,
                    54, 5, 0, 0, 0,
                ];
                (200, "OK", header("Content-Encoding", "gzip"), body.to_vec())
            }
            "/redirect" => (302, "Found", header("Location", "/json"), vec![]),
            "/conflict" => (409, "path/conflict/file", vec![], b"{\"why\": 1}".to_vec()),
            "/close" => (0, "", vec![], vec![]),
            "/slow" => (1, "", vec![], vec![]),
            _ => ok(request.body.clone()),
        }
    });
    let fixture = Fixture::new();
    let code = r#"
        const base = 'URL';
        const {request} = context;
        let response = await request(`${base}/json`);
        assert.strictEqual(response.statusCode, 200);
        assert.strictEqual(response.body, '{"a": 1}');
        assert.deepStrictEqual((await request(`${base}/json`, {json: true})).body, {a: 1});
        assert.deepStrictEqual(await request(`${base}/json`).json(), {a: 1});
        assert.strictEqual((await request(`${base}/gzip`)).body, 'hello');
        assert.deepStrictEqual((await request(`${base}/gzip`, {encoding: null})).body, Buffer.from('hello'));
        assert.strictEqual((await request(`${base}/redirect`)).url, `${base}/json`);

        // v9 style and later style
        await request(`${base}/echo`, {json: true, body: {b: 2}});
        response = await request.post({url: `${base}/echo`, json: {b: 2}, responseType: 'json'});
        assert.deepStrictEqual(response.body, {b: 2});
        response = await request('echo', {baseUrl: base, form: true, body: {x: 'a b', y: 1}, headers: {'X-Test': 'yes'}, query: {q: 'ü'}});
        assert.strictEqual(response.body, 'x=a+b&y=1');
        await request.put(new URL(`${base}/echo`), {body: Buffer.from([1, 2, 3])});

        let error = await request(`${base}/conflict`).catch(error => error);
        assert.strictEqual(error.name, 'HTTPError');
        assert.strictEqual(error.statusCode, 409);
        assert.strictEqual(error.statusMessage, 'path/conflict/file');
        assert.strictEqual(error.body, '{"why": 1}');
        assert.strictEqual(error.message, 'Response code 409 (path/conflict/file)');
        assert.strictEqual((await request(`${base}/conflict`, {throwHttpErrors: false})).statusCode, 409);
        error = await request.post(`${base}/close`).catch(error => error);
        assert.strictEqual(error.name, 'RequestError');
        assert.strictEqual(error.code, 'ECONNRESET');
        error = await request('http://127.0.0.1:1/', {retry: 0}).catch(error => error);
        assert.strictEqual(error.code, 'ECONNREFUSED');
        error = await request(`${base}/slow`, {timeout: 50, retry: 0}).catch(error => error);
        assert.strictEqual(error.name, 'TimeoutError');
        const pending = request(`${base}/slow`);
        setTimeout(() => pending.cancel(), 20);
        await assert.rejects(pending, {name: 'CancelError'});
    "#
    .replace("URL'", &format!("{}'", server.url));
    fixture.share(&code).0.unwrap();
    let received = server.received();
    let echo: Vec<_> = received
        .iter()
        .filter(|r| r.path.starts_with("/echo"))
        .collect();
    assert_eq!(echo[0].method, "POST");
    assert_eq!(echo[0].headers["content-type"], "application/json");
    assert_eq!(echo[0].headers["accept"], "application/json");
    assert_eq!(echo[2].path, "/echo?q=%C3%BC");
    assert_eq!(echo[2].headers["x-test"], "yes");
    assert_eq!(
        echo[2].headers["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        (echo[3].method.as_str(), &echo[3].body[..]),
        ("PUT", &[1, 2, 3][..])
    );
}

#[test]
fn uploads_streams_with_progress() {
    let server = Server::new(|_| ok(r#"{"data": {"link": "http://i.imgur.com/x.gif"}}"#));
    let fixture = Fixture::new();
    let code = r#"
        const fs = require('fs');
        const {Readable} = require('stream');
        const path = await context.filePath();
        fs.writeFileSync(path, Buffer.alloc(1000000, 7));

        // What the form-data package does
        const boundary = 'xyz';
        const form = Readable.from((async function * () {
          yield Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="image"\r\n\r\n`);
          for await (const chunk of fs.createReadStream(path)) yield chunk;
          yield Buffer.from(`\r\n--${boundary}--\r\n`);
        })());
        form.getBoundary = () => boundary;
        const request = context.request('URL/form', {method: 'post', body: form});
        await request;

        const upload = context.request('URL/file', {body: fs.createReadStream(path)});
        upload.on('uploadProgress', ({percent}) => context.setProgress('Uploading…', percent));
        const {body} = await upload;
        const url = require('url');
        const link = url.parse(JSON.parse(body).data.link);
        link.protocol = 'https';
        context.copyToClipboard(url.format(link));

        // Plain http, as npm packages use it
        const text = await new Promise((resolve, reject) => {
          const request = require('http').request('URL/plain', {method: 'POST', headers: {'Content-Length': 5}}, response => {
            const parts = [];
            response.on('data', part => parts.push(part)).on('end', () => resolve(Buffer.concat(parts).toString()));
          });
          request.on('error', reject);
          request.write('he');
          request.end('llo');
        });
        assert.ok(text.includes('imgur'));
    "#
    .replace("URL/", &format!("{}/", server.url));
    let (result, progress) = fixture.share(&code);
    result.unwrap();
    assert_eq!(fixture.host.calls(), ["copy https://i.imgur.com/x.gif"]);
    let received = server.received();
    assert_eq!(
        received[0].headers["content-type"],
        "multipart/form-data; boundary=xyz"
    );
    assert!(received[0].body.len() > 1_000_000);
    assert_eq!(received[1].headers["content-length"], "1000000");
    assert!(received[1].body.iter().all(|byte| *byte == 7));
    assert_eq!(received[2].body, b"hello");
    let steps: Vec<f32> = progress.iter().filter_map(|p| p.fraction).collect();
    assert!(steps.len() > 5, "{steps:?}");
    assert!(steps.is_sorted() && steps[0] == 0.0 && *steps.last().unwrap() == 1.0);
}

#[test]
fn edits() {
    let fixture = Fixture::new();
    fixture.plugin(
        "kap-edit",
        &[(
            "index.js",
            r#"
            const PCancelable = require('./p-cancelable');
            const assert = require('assert');
            exports.editServices = [{
              title: 'Reverse',
              action: PCancelable.fn(async (context, onCancel) => {
                assert.deepStrictEqual(context.exportOptions, {width: 640, height: 480, format: 'gif', fps: 30, duration: 2.5, isMuted: true, loop: true});
                const process = context.convert(['-i', context.inputPath, '-vf', 'reverse', context.outputPath], 'Reversing');
                onCancel(() => process.cancel());
                await process;
              })
            }, {
              title: 'Hang',
              action: PCancelable.fn(async (context, onCancel) => {
                onCancel(() => context.notify('cleaned up'));
                await new Promise(resolve => setTimeout(resolve, 60000));
              })
            }, {title: 'Lazy', action: async () => {}}];
            "#,
        ), (
            "p-cancelable.js",
            r#"
            module.exports = class PCancelable {
              static fn(action) {
                return (...args) => new PCancelable((resolve, reject, onCancel) => { args.push(onCancel); action(...args).then(resolve, reject); });
              }
              constructor(executor) {
                this.handlers = [];
                this.promise = new Promise((resolve, reject) => {
                  this.reject = reject;
                  executor(resolve, reject, handler => this.handlers.push(handler));
                });
              }
              then(...args) { return this.promise.then(...args); }
              catch(...args) { return this.promise.catch(...args); }
              cancel() { for (const handler of this.handlers) handler(); this.reject(Object.assign(new Error('Promise was canceled'), {name: 'CancelError'})); }
            };
            "#,
        )],
    );
    let request = fixture.edit_request(CancelToken::new());
    let output = request.output.clone();
    fixture
        .plugins
        .edit("kap-edit", "Reverse", request)
        .unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), "input");
    fs::remove_file(&output).unwrap();
    let request = fixture.edit_request(CancelToken::new());
    let error = fixture.plugins.edit("kap-edit", "Lazy", request);
    assert!(error.unwrap_err().to_string().contains("did not create"));
    let request = fixture.edit_request(cancel_after(200));
    let result = fixture.plugins.edit("kap-edit", "Hang", request);
    assert!(result.unwrap_err().is_canceled());
    assert_eq!(fixture.host.calls(), ["notify edit: cleaned up"]);
}

#[test]
fn records() {
    let fixture = Fixture::new();
    fixture.plugin(
        "kap-record",
        &[(
            "index.js",
            r#"
            const assert = require('assert');
            const {spawn} = require('child_process');
            let ticks = 0;
            const willStartRecording = async context => {
              const {state, apertureOptions, setRecordingName} = context;
              assert.deepStrictEqual(apertureOptions, {
                fps: 60, showCursor: true, highlightClicks: false, screenId: 7, audioDeviceId: 'mic',
                cropArea: {x: 1, y: 2, width: 30, height: 40}
              });
              state.persistedState = {pid: 5};
              state.child = spawn(process.execPath, ['--list'], {stdio: 'ignore'});
              state.method = () => 'live';
              setInterval(() => { ticks++; }, 10);
              setRecordingName('My recording');
            };
            exports.recordServices = [{
              title: 'Record',
              willStartRecording,
              didStopRecording: async ({state, notify}) => {
                assert.ok(ticks > 1);
                notify(`${state.method()} ${typeof state.child.kill} ${state.persistedState.pid} ${state.added}`);
              },
              willEnable: async () => false,
              cleanUp: persisted => { require('electron').clipboard.writeText(`clean ${persisted.pid}`); }
            }];
            "#,
        )],
    );
    let hook = |hook, state| {
        let plugins = &fixture.plugins;
        plugins.record_hook("kap-record", "Record", hook, &capture(), state)
    };
    assert!(!hook(RecordHook::WillEnable, json!({})).unwrap().enabled);
    let started = hook(RecordHook::WillStart, json!({})).unwrap();
    assert_eq!(started.recording_name.as_deref(), Some("My recording"));
    assert_eq!(started.state["persistedState"], json!({"pid": 5}));
    let mut state = hook(RecordHook::DidStart, started.state).unwrap().state;
    std::thread::sleep(Duration::from_millis(300));
    state["added"] = json!(1);
    hook(RecordHook::DidStop, state.clone()).unwrap();
    hook(RecordHook::CleanUp, state).unwrap();
    assert_eq!(
        fixture.host.calls(),
        ["notify record: live function 5 1", "copy clean 5"]
    );
}

#[test]
fn deep_links() {
    let fixture = Fixture::new();
    let plugins = fixture.plugins.clone();
    let host = fixture.host.clone();
    let user = std::thread::spawn(move || {
        wait_for("browser", || !host.calls().is_empty());
        std::thread::sleep(Duration::from_millis(50));
        plugins.deep_link("kap-other", "wrong");
        plugins.deep_link("kap-test", "auth?code=1");
    });
    let code = "const link = context.waitForDeepLink(); require('electron').shell.openExternal('https://login'); context.notify(await link);";
    fixture.share(code).0.unwrap();
    user.join().unwrap();
    assert_eq!(
        fixture.host.calls(),
        ["open https://login", "notify test: auth?code=1"]
    );
}

#[test]
fn reports_problems() {
    let fixture = Fixture::new();
    let service = "exports.shareServices = [{title: 'A', formats: [], action() {}}];";
    let window = format!("const {{BrowserWindow}} = require('electron');{service}");
    let module = format!("require('fs').writeFileSync('ran', ''); require('vm');{service}");
    fixture.plugin("kap-window", &[("index.js", &window)]);
    fixture.plugin("kap-module", &[("index.js", &module)]);
    fixture.plugin("kap-syntax", &[("index.js", "let = = 1")]);
    fixture.plugin("kap-throws", &[("index.js", "throw new Error('at load')")]);
    fixture.plugin("kap-empty", &[("index.js", "")]);
    fixture.plugin(
        "kap-old",
        &[
            ("index.js", service),
            (
                "package.json",
                r#"{"name": "kap-old", "version": "1.0.0", "kap": {"version": ">=99"}}"#,
            ),
        ],
    );
    let installed = fixture.plugins.installed();
    let problem = |name: &str| {
        let plugin = installed.iter().find(|p| p.name == name).unwrap();
        plugin.problem.clone().unwrap()
    };
    assert!(problem("kap-window").contains("BrowserWindow"));
    assert!(problem("kap-module").contains("“vm”"));
    assert!(problem("kap-syntax").contains("can't be parsed"));
    assert_eq!(problem("kap-throws"), "Failed to load: Error: at load");
    assert!(problem("kap-empty").contains("no share"));
    assert_eq!(problem("kap-old"), "Requires Kap >=99");
    assert!(!fixture.plugins.is_configured("kap-window", "A"));
}

#[test]
fn node_basics() {
    let fixture = check(
        r#"
        const {EventEmitter, once} = require('events');
        const util = require('util');
        const path = require('path');
        const os = require('os');

        // Event loop order
        const order = [];
        setTimeout(() => order.push('timeout'), 0);
        setImmediate(() => order.push('immediate'));
        Promise.resolve().then(() => order.push('promise'));
        process.nextTick(() => order.push('tick'));
        await new Promise(resolve => setTimeout(resolve, 20));
        assert.deepStrictEqual(order.slice(0, 2).sort(), ['promise', 'tick']);
        assert.strictEqual(order.length, 4);
        const emitter = new EventEmitter();
        setTimeout(() => emitter.emit('ready', 1), 1);
        assert.deepStrictEqual(await once(emitter, 'ready'), [1]);

        // Bytes and text
        assert.strictEqual(Buffer.from('héllo').toString('base64'), 'aMOpbGxv');
        assert.strictEqual(Buffer.from('aMOpbGxv', 'base64').toString(), 'héllo');
        assert.strictEqual(Buffer.from('ff00', 'hex').readUInt16BE(0), 0xff00);
        assert.strictEqual(Buffer.concat([Buffer.from('a'), Buffer.from('b')]).toString('latin1'), 'ab');
        assert.ok(Buffer.from('x') instanceof Uint8Array && Buffer.isBuffer(Buffer.alloc(1).slice(0)));
        const buffer = Buffer.alloc(6);
        assert.strictEqual(buffer.write('abc', 1), 3);
        assert.strictEqual(buffer.write('zz', 4, 'latin1'), 2);
        assert.strictEqual(buffer.toString('utf8', 1, 6), 'abczz');
        assert.strictEqual(new TextDecoder().decode(new TextEncoder().encode('€')), '€');
        assert.strictEqual(new TextDecoder().decode(new TextEncoder().encode('a\ud83d')), 'a\ufffd');
        assert.strictEqual(Buffer.from('\ud83d').toString('hex'), 'efbfbd');
        const decoder = new TextDecoder();
        assert.strictEqual(decoder.decode(new Uint8Array([0xE2, 0x82]), {stream: true}) + decoder.decode(new Uint8Array([0xAC])), '€');
        assert.strictEqual(atob(btoa('hi')), 'hi');

        // URLs
        const url = new URL('../b?x=1#h', 'https://user:pw@example.com:8080/a/c');
        assert.strictEqual(url.href, 'https://user:pw@example.com:8080/b?x=1#h');
        url.searchParams.append('y', 'a b');
        assert.strictEqual(url.search, '?x=1&y=a+b');
        url.search = '?z=1';
        assert.strictEqual(url.searchParams.get('z'), '1');
        assert.throws(() => new URL('nope'), {code: 'ERR_INVALID_URL'});
        assert.strictEqual(require('url').resolve('https://a.com/b/', 'c'), 'https://a.com/b/c');
        assert.strictEqual(require('url').parse('http://a.com/?q=1', true).query.q, '1');
        assert.strictEqual(require('querystring').stringify({a: 'b c', d: [1, 2]}), 'a=b%20c&d=1&d=2');
        assert.strictEqual(require('url').fileURLToPath(require('url').pathToFileURL(__filename)), __filename);

        // crypto and zlib
        const crypto = require('crypto');
        assert.strictEqual(crypto.createHash('md5').update('a').digest('hex'), '0cc175b9c0f1b6a831c399e269772661');
        assert.strictEqual(crypto.createHmac('sha256', 'key').update('data').digest('hex'), '5031fe3d989c6d1537a013fa6e739da23463fdaec3b70137d828e36ace221bd0');
        assert.strictEqual(crypto.randomBytes(8).length, 8);
        assert.match(crypto.randomUUID(), /^[\da-f]{8}-[\da-f]{4}-4/);
        const zlib = require('zlib');
        assert.strictEqual(zlib.gunzipSync(zlib.gzipSync('zip')).toString(), 'zip');
        assert.strictEqual(zlib.gunzipSync(zlib.gzipSync('zip'), {maxOutputLength: 3}).toString(), 'zip');
        assert.throws(() => zlib.gunzipSync(zlib.gzipSync('zip'), {maxOutputLength: 2}), {code: 'ERR_BUFFER_TOO_LARGE'});
        // 300 MB of zeros in under 1 MB, as separate members so that making it is quick.
        const zeros = zlib.gzipSync(Buffer.alloc(10 * 1024 * 1024));
        const bomb = Buffer.concat(Array(30).fill(zeros));
        assert.throws(() => zlib.unzipSync(bomb), {code: 'ERR_BUFFER_TOO_LARGE'});

        // Files
        const fs = require('fs');
        const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'kap-test-'));
        const file = path.join(dir, 'x', 'y', 'f.txt');
        fs.mkdirSync(path.dirname(file), {recursive: true});
        await fs.promises.writeFile(file, 'one');
        fs.appendFileSync(file, ' two');
        assert.strictEqual(await util.promisify(fs.readFile)(file, 'utf8'), 'one two');
        assert.strictEqual(fs.statSync(file).size, 7);
        assert.ok(fs.statSync(dir).isDirectory() && fs.lstatSync(file).isFile());
        assert.deepStrictEqual(fs.readdirSync(path.join(dir, 'x')), ['y']);
        const {pipeline} = require('stream');
        await util.promisify(pipeline)(fs.createReadStream(file, {start: 4}), zlib.createGzip(), fs.createWriteStream(`${file}.gz`));
        assert.strictEqual(zlib.gunzipSync(fs.readFileSync(`${file}.gz`)).toString(), 'two');
        assert.throws(() => fs.readFileSync('/does/not/exist'), {code: 'ENOENT', syscall: 'open', errno: -2});
        await assert.rejects(fs.promises.stat('/does/not/exist'), /ENOENT: no such file or directory, stat '\/does/);
        const failing = fs.createReadStream('/does/not/exist');
        const [error] = await once(failing, 'error');
        assert.strictEqual(error.code, 'ENOENT');
        fs.rmSync(dir, {recursive: true});
        assert.ok(!fs.existsSync(dir));

        // process
        assert.strictEqual(process.env.CARGO_PKG_NAME, undefined);
        assert.ok(process.env.PATH);
        assert.strictEqual(util.format('%s %d %j', 'a', 1, {b: 2}, [3]), 'a 1 {"b":2} [ 3 ]');
        assert.strictEqual(util.inspect({a: {b: {c: {}}}, d: 'x'}), "{ a: { b: { c: {} } }, d: 'x' }");
        console.log('visible in the log', new Map([[1, 2]]));
        const missing = './missing';
        assert.throws(() => require(missing), {code: 'MODULE_NOT_FOUND'});
        "#,
    );
    assert!(fixture.host.calls().is_empty());
}

#[cfg(unix)]
#[test]
fn child_processes() {
    check(
        r#"
        const {spawn, execFile, exec, spawnSync, execFileSync} = require('child_process');
        const {promisify} = require('util');
        const {once} = require('events');
        assert.strictEqual((await promisify(execFile)('echo', ['a b'])).stdout, 'a b\n');
        assert.strictEqual((await promisify(exec)('echo $((1 + 2))')).stdout, '3\n');
        const error = await promisify(exec)('echo bad >&2; exit 3').catch(error => error);
        assert.strictEqual(error.code, 3);
        assert.strictEqual(error.stderr, 'bad\n');
        assert.strictEqual((await promisify(execFile)('/no/such/file').catch(error => error)).code, 'ENOENT');

        const cat = spawn('cat');
        cat.stdin.end('through');
        const parts = [];
        cat.stdout.on('data', part => parts.push(part));
        assert.deepStrictEqual(await once(cat, 'close'), [0, null]);
        assert.strictEqual(Buffer.concat(parts).toString(), 'through');

        const sleep = spawn('sleep', ['60']);
        setTimeout(() => sleep.kill(), 20);
        assert.deepStrictEqual(await once(sleep, 'exit'), [null, 'SIGTERM']);

        assert.strictEqual(execFileSync('cat', {input: 'sync', encoding: 'utf8'}), 'sync');
        assert.strictEqual(spawnSync('sh', ['-c', 'exit 4']).status, 4);
        assert.strictEqual(spawnSync('/no/such/file').error.code, 'ENOENT');
        assert.strictEqual(spawnSync('sleep', ['60'], {timeout: 50}).error.code, 'ETIMEDOUT');
        assert.strictEqual(execFileSync('sh', ['-c', 'echo $X$HOME'], {env: {X: 1}}).toString(), '1\n');
        "#,
    );

    // Canceling reaches grandchildren.
    let fixture = Fixture::new();
    let marker = fixture.dir.path().join("marker");
    let code = format!(
        "require('child_process').spawn('sh', ['-c', 'sleep 1; touch {}; sleep 60']); await new Promise(resolve => setTimeout(resolve, 60000));",
        marker.display()
    );
    let (result, _) = fixture.share_with(&code, cancel_after(100));
    assert!(result.unwrap_err().is_canceled());
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn sync_children_keep_their_limits() {
    let started = Instant::now();
    check(
        r#"
        const {spawnSync} = require('child_process');
        // The shell exits at once, but what it leaves behind keeps the pipes open.
        const held = spawnSync('/bin/sh', ['-c', 'sleep 20 & echo hi'], {timeout: 200});
        assert.strictEqual(held.error.code, 'ETIMEDOUT');
        const flood = spawnSync('/usr/bin/head', ['-c', String(300 * 1024 * 1024), '/dev/zero']);
        assert.strictEqual(flood.error.code, 'ENOBUFS');
        assert.strictEqual(flood.stdout, null);
        "#,
    );
    assert!(started.elapsed() < Duration::from_secs(15));
}
