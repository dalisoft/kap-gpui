//! The event loop, lazily loaded globals and data flow of the plugin runtime.

mod common;

use common::*;
use kap_core::{CancelToken, CaptureOptions};
use kap_plugins::RecordHook;
use std::{fs, time::Duration};

#[test]
fn lazy_globals_act_like_plain_ones() {
    let (result, _) = Fixture::new().share(
        r#"
        const path = require('path');
        assert.strictEqual(__dirname, path.dirname(__filename));
        assert.strictEqual(typeof Buffer.from, 'function');
        assert.strictEqual(Buffer, require('buffer').Buffer);
        assert.strictEqual(URL, require('url').URL);
        assert.strictEqual(new TextDecoder().decode(new TextEncoder().encode('é')), 'é');
        assert.strictEqual(typeof performance.now(), 'number');
        for (const name of ['AbortController', 'AbortSignal', 'Event', 'EventTarget', 'URLSearchParams', 'atob', 'btoa', 'crypto', 'structuredClone', 'console']) {
            assert.ok(name in globalThis, name);
            assert.ok(globalThis[name], name);
            assert.ok(!Object.keys(globalThis).includes(name), name);
        }
        globalThis.URLSearchParams = 1;
        assert.strictEqual(URLSearchParams, 1);

        assert.strictEqual(context.request, context.request);
        assert.strictEqual(typeof context.request.post, 'function');
        const copy = {...context};
        assert.strictEqual(copy.request, context.request);
        context.request = 'mock';
        assert.strictEqual(context.request, 'mock');
        "#,
    );
    result.unwrap();
}

#[test]
fn timers_keep_their_order() {
    let (result, _) = Fixture::new().share(
        r#"
        const seen = [];
        const busy = until => { const end = Date.now() + until; while (Date.now() < end); };
        const add = (name, delay) => setTimeout(() => seen.push(name), delay);
        add('c', 30);
        add('a', 10);
        add('b1', 20);
        add('b2', 20);
        const cleared = add('cleared', 25);
        const postponed = add('postponed', 15);
        setTimeout(() => {
            clearTimeout(cleared);
            postponed.refresh();
            Promise.resolve().then(() => seen.push('job'));
            setImmediate(() => seen.push('immediate'));
        }, 5);
        // All are due at once by now.
        busy(60);
        await new Promise(resolve => setTimeout(resolve, 60));
        assert.deepStrictEqual(seen, ['job', 'immediate', 'a', 'b1', 'b2', 'c', 'postponed']);

        let count = 0;
        await new Promise(resolve => {
            const interval = setInterval(() => {
                if (++count === 3) { clearInterval(interval); setTimeout(resolve, 20); }
            }, 2);
        });
        assert.strictEqual(count, 3);
        await Promise.all(Array.from({length: 3000}, (_, index) => new Promise(resolve => setTimeout(resolve, index % 7))));
        "#,
    );
    result.unwrap();
}

#[test]
fn callbacks_added_by_jobs_run_at_once() {
    let (result, _) = Fixture::new().share(
        r#"
        const start = Date.now();
        for (let index = 0; index < 100; index++) {
            await new Promise(resolve => Promise.resolve().then(() => process.nextTick(() => setImmediate(resolve))));
        }
        // Each took one 20 ms wait of the event loop.
        assert.ok(Date.now() - start < 1000);
        "#,
    );
    result.unwrap();
}

#[test]
fn converts_binary_strings() {
    let (result, _) = Fixture::new().share(
        r#"
        const all = Buffer.from(Array.from({length: 256}, (_, index) => index));
        for (const name of ['latin1', 'binary']) {
            const text = all.toString(name);
            assert.strictEqual(text, String.fromCharCode(...all));
            assert.deepStrictEqual(Buffer.from(text, name), all);
            assert.strictEqual(Buffer.byteLength(text, name), 256);
            assert.strictEqual(all.toString(name, 0xE8, 0xEA), 'èé');
        }
        assert.deepStrictEqual([...Buffer.from('aĀ€', 'latin1')], [0x61, 0x00, 0xAC]);
        assert.deepStrictEqual([...Buffer.from('😀\uD83D!', 'latin1')], [0x3D, 0x00, 0x3D, 0x21]);
        assert.deepStrictEqual([...Buffer.from('abc', 'latin1')], [0x61, 0x62, 0x63]);
        assert.strictEqual(Buffer.from('').toString('latin1'), '');
        assert.strictEqual(btoa(atob('/+7dzLs=')), '/+7dzLs=');
        "#,
    );
    result.unwrap();
}

#[test]
fn sends_large_bodies_whole() {
    let server = Server::new(|_| ok("done"));
    let (result, _) = Fixture::new().share(&format!(
        r#"
        const http = require('http');
        const body = Buffer.alloc(1000003);
        for (let index = 0; index < body.length; index += 997) body[index] = index;
        const send = headers => new Promise((resolve, reject) => {{
            const request = http.request('{}/', {{method: 'POST', headers}}, response => {{
                const parts = [];
                response.on('data', part => parts.push(part));
                response.on('end', () => resolve(Buffer.concat(parts).toString()));
            }});
            request.on('error', reject);
            request.end(body);
        }});
        assert.strictEqual(await send({{}}), 'done');
        assert.strictEqual(await send({{'Content-Length': body.length}}), 'done');
        "#,
        server.url
    ));
    result.unwrap();
    let mut body = vec![0; 1_000_003];
    for index in (0..body.len()).step_by(997) {
        body[index] = index as u8;
    }
    let received = server.received();
    assert_eq!(received.len(), 2);
    for request in received {
        assert_eq!(request.headers["content-length"], "1000003");
        assert!(!request.headers.contains_key("transfer-encoding"));
        assert!(request.body == body);
    }
}

#[test]
fn sessions_run_timers_between_hooks_and_end_when_replaced() {
    let fixture = Fixture::new();
    let log = fixture.dir.path().join("log");
    fixture.plugin(
        "kap-ticks",
        &[(
            "index.js",
            &format!(
                "let run; exports.recordServices = [{{title: 'Ticks', willStartRecording() {{ run = Date.now(); setInterval(() => require('fs').appendFileSync({:?}, run + '\\n'), 5); }}, didStopRecording() {{}}}}];",
                log.display().to_string()
            ),
        )],
    );
    let options = CaptureOptions {
        display_id: 1,
        crop: None,
        fps: 30,
        show_cursor: true,
        highlight_clicks: false,
        audio_input: None,
        output: "out.mp4".into(),
    };
    let start = || {
        let hook = RecordHook::WillStart;
        let state = serde_json::json!({});
        let result = fixture
            .plugins
            .record_hook("kap-ticks", "Ticks", hook, &options, state);
        result.unwrap();
    };
    let runs = || {
        let text = fs::read_to_string(&log).unwrap_or_default();
        text.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    start();
    wait_for("timers between hooks", || runs().len() > 5);
    let first = runs()[0].clone();
    // Ends the first session.
    start();
    wait_for("the second session", || runs().iter().any(|r| *r != first));
    std::thread::sleep(Duration::from_millis(100));
    let before = runs().iter().filter(|run| **run == first).count();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        runs().iter().filter(|run| **run == first).count(),
        before,
        "the replaced session still runs"
    );
}

#[cfg(unix)]
#[test]
fn child_output_waits_for_the_plugin() {
    let fixture = Fixture::new();
    let marker = fixture.dir.path().join("written");
    let (result, _) = fixture.share(&format!(
        r#"
        const {{spawn}} = require('child_process');
        const {{once}} = require('events');
        const fs = require('fs');
        const size = 20 * 1024 * 1024;
        const child = spawn('sh', ['-c', 'head -c {size} /dev/zero; echo x > "$0"; echo end >&2', '{marker}']);
        const errors = [];
        child.stderr.on('data', part => errors.push(part));
        // Nobody reads yet, first while JavaScript is busy, then while it waits.
        const end = Date.now() + 300;
        while (Date.now() < end);
        await new Promise(resolve => setTimeout(resolve, 300));
        assert.ok(!fs.existsSync('{marker}'), 'the child was not held back');
        let received = 0;
        child.stdout.on('data', part => {{ received += part.length; }});
        assert.deepStrictEqual(await once(child, 'close'), [0, null]);
        assert.strictEqual(received, size);
        assert.strictEqual(Buffer.concat(errors).toString(), 'end\n');

        // Output that is thrown away holds nothing back.
        const ignored = spawn('head', ['-c', String(size), '/dev/zero']);
        ignored.stdout.destroy();
        assert.deepStrictEqual(await once(ignored, 'close'), [0, null]);
        "#,
        size = 20 * 1024 * 1024,
        marker = marker.display()
    ));
    result.unwrap();
}

#[cfg(unix)]
#[test]
fn unread_child_output_does_not_outlive_the_plugin() {
    let fixture = Fixture::new();
    let marker = fixture.dir.path().join("written");
    let (result, _) = fixture.share_with(
        &format!(
            "require('child_process').spawn('sh', ['-c', 'head -c 20000000 /dev/zero; echo x > \"$0\"', '{}']).unref();",
            marker.display()
        ),
        CancelToken::new(),
    );
    result.unwrap();
    // The child goes on once the plugin is gone.
    wait_for("end of the child", || marker.exists());
}

#[cfg(unix)]
#[test]
fn spawn_sync_respects_max_buffer() {
    let (result, _) = Fixture::new().share(
        r#"
        const {spawnSync, execFileSync} = require('child_process');
        const result = spawnSync('head', ['-c', '100', '/dev/zero'], {maxBuffer: 10});
        assert.strictEqual(result.error.code, 'ENOBUFS');
        assert.strictEqual(result.stdout.length, 10);
        assert.throws(() => execFileSync('head', ['-c', '100', '/dev/zero'], {maxBuffer: 10}), {code: 'ENOBUFS'});
        const fits = spawnSync('head', ['-c', '100', '/dev/zero'], {maxBuffer: 100});
        assert.strictEqual(fits.error, undefined);
        assert.strictEqual(fits.stdout.length, 100);
        "#,
    );
    result.unwrap();
}
