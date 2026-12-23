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
