//! The event loop, lazily loaded globals and data flow of the plugin runtime.

mod common;

use common::*;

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
