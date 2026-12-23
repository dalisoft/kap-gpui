//! The JavaScript side of the runtime: our Node shims in `js/node` and MIT-licensed packages in
//! `js/vendor`, unmodified and each with its license.

/// Names that need Electron itself. Plugins using them are reported instead of run.
pub const ELECTRON_UNSUPPORTED: &[&str] = &[
    "BaseWindow",
    "BrowserView",
    "BrowserWindow",
    "Menu",
    "MenuItem",
    "TouchBar",
    "Tray",
    "WebContentsView",
    "desktopCapturer",
    "globalShortcut",
    "ipcMain",
    "remote",
    "screen",
    "session",
    "webContents",
];

pub const BOOTSTRAP: &str = include_str!("js/bootstrap.js");

/// An internal module by the name `require` uses inside the runtime.
pub fn source(name: &str) -> Option<&'static str> {
    let find = |name: &str| {
        SOURCES
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, source)| *source)
    };
    find(name.strip_suffix(".js").unwrap_or(name))
}

const SOURCES: &[(&str, &str)] = &[
    ("assert", include_str!("js/node/assert.js")),
    ("async_hooks", include_str!("js/node/async_hooks.js")),
    ("buffer", include_str!("js/node/buffer.js")),
    ("child_process", include_str!("js/node/child_process.js")),
    ("console", include_str!("js/node/console.js")),
    ("context", include_str!("js/node/context.js")),
    ("crypto", include_str!("js/node/crypto.js")),
    ("dgram", include_str!("js/node/dgram.js")),
    ("domain", include_str!("js/node/domain.js")),
    ("dns", include_str!("js/node/dns.js")),
    ("electron", include_str!("js/node/electron.js")),
    ("events", include_str!("js/node/events.js")),
    ("fs", include_str!("js/node/fs.js")),
    ("got", include_str!("js/node/got.js")),
    ("helpers", include_str!("js/node/helpers.js")),
    ("http", include_str!("js/node/http.js")),
    ("http2", include_str!("js/node/http2.js")),
    ("net", include_str!("js/node/net.js")),
    ("os", include_str!("js/node/os.js")),
    ("path-internals", include_str!("js/node/path-internals.js")),
    ("querystring", include_str!("js/node/querystring.js")),
    ("timers", include_str!("js/node/timers.js")),
    ("tls", include_str!("js/node/tls.js")),
    ("url", include_str!("js/node/url.js")),
    ("util", include_str!("js/node/util.js")),
    ("web", include_str!("js/node/web.js")),
    ("whatwg-url", include_str!("js/node/whatwg-url.js")),
    ("zlib", include_str!("js/node/zlib.js")),
    ("vendor/path", include_str!("js/vendor/path.js")),
    (
        "vendor/base64-js/index",
        include_str!("js/vendor/base64-js/index.js"),
    ),
    (
        "vendor/buffer/index",
        include_str!("js/vendor/buffer/index.js"),
    ),
    (
        "vendor/events/events",
        include_str!("js/vendor/events/events.js"),
    ),
    (
        "vendor/ieee754/index",
        include_str!("js/vendor/ieee754/index.js"),
    ),
    (
        "vendor/punycode/punycode",
        include_str!("js/vendor/punycode/punycode.js"),
    ),
    (
        "vendor/readable-stream/lib/stream",
        include_str!("js/vendor/readable-stream/lib/stream.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/validators",
        include_str!("js/vendor/readable-stream/lib/internal/validators.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/add-abort-signal",
        include_str!("js/vendor/readable-stream/lib/internal/streams/add-abort-signal.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/buffer_list",
        include_str!("js/vendor/readable-stream/lib/internal/streams/buffer_list.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/compose",
        include_str!("js/vendor/readable-stream/lib/internal/streams/compose.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/destroy",
        include_str!("js/vendor/readable-stream/lib/internal/streams/destroy.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/duplex",
        include_str!("js/vendor/readable-stream/lib/internal/streams/duplex.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/duplexify",
        include_str!("js/vendor/readable-stream/lib/internal/streams/duplexify.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/end-of-stream",
        include_str!("js/vendor/readable-stream/lib/internal/streams/end-of-stream.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/from",
        include_str!("js/vendor/readable-stream/lib/internal/streams/from.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/lazy_transform",
        include_str!("js/vendor/readable-stream/lib/internal/streams/lazy_transform.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/legacy",
        include_str!("js/vendor/readable-stream/lib/internal/streams/legacy.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/operators",
        include_str!("js/vendor/readable-stream/lib/internal/streams/operators.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/passthrough",
        include_str!("js/vendor/readable-stream/lib/internal/streams/passthrough.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/pipeline",
        include_str!("js/vendor/readable-stream/lib/internal/streams/pipeline.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/readable",
        include_str!("js/vendor/readable-stream/lib/internal/streams/readable.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/state",
        include_str!("js/vendor/readable-stream/lib/internal/streams/state.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/transform",
        include_str!("js/vendor/readable-stream/lib/internal/streams/transform.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/utils",
        include_str!("js/vendor/readable-stream/lib/internal/streams/utils.js"),
    ),
    (
        "vendor/readable-stream/lib/internal/streams/writable",
        include_str!("js/vendor/readable-stream/lib/internal/streams/writable.js"),
    ),
    (
        "vendor/readable-stream/lib/ours/errors",
        include_str!("js/vendor/readable-stream/lib/ours/errors.js"),
    ),
    (
        "vendor/readable-stream/lib/ours/primordials",
        include_str!("js/vendor/readable-stream/lib/ours/primordials.js"),
    ),
    (
        "vendor/readable-stream/lib/ours/util",
        include_str!("js/vendor/readable-stream/lib/ours/util.js"),
    ),
    (
        "vendor/readable-stream/lib/ours/util/inspect",
        include_str!("js/vendor/readable-stream/lib/ours/util/inspect.js"),
    ),
    (
        "vendor/readable-stream/lib/stream/promises",
        include_str!("js/vendor/readable-stream/lib/stream/promises.js"),
    ),
    (
        "vendor/string_decoder/lib/string_decoder",
        include_str!("js/vendor/string_decoder/lib/string_decoder.js"),
    ),
    ("vendor/url/url", include_str!("js/vendor/url/url.js")),
    (
        "stream",
        r#"module.exports = require('vendor/readable-stream/lib/stream');"#,
    ),
    (
        "stream/promises",
        r#"module.exports = require('stream').promises;"#,
    ),
    (
        "string_decoder",
        r#"module.exports = require('vendor/string_decoder/lib/string_decoder');"#,
    ),
    ("safe-buffer", r#"module.exports = require('buffer');"#),
    (
        "punycode",
        r#"module.exports = require('vendor/punycode/punycode');"#,
    ),
    (
        "base64-js",
        r#"module.exports = require('vendor/base64-js/index');"#,
    ),
    (
        "ieee754",
        r#"module.exports = require('vendor/ieee754/index');"#,
    ),
    ("qs", r#"module.exports = require('querystring');"#),
    (
        "abort-controller",
        r#"const {AbortController, AbortSignal} = require('web'); module.exports = {AbortController, AbortSignal};"#,
    ),
    ("path", r#"module.exports = require('vendor/path');"#),
    ("path/posix", r#"module.exports = require('path').posix;"#),
    ("path/win32", r#"module.exports = require('path').win32;"#),
    (
        "internal/constants",
        r#"module.exports = require('path-internals');"#,
    ),
    (
        "internal/validators",
        r#"module.exports = require('path-internals');"#,
    ),
    (
        "internal/util",
        r#"module.exports = require('path-internals');"#,
    ),
    ("fs/promises", r#"module.exports = require('fs').promises;"#),
    (
        "timers/promises",
        r#"module.exports = require('timers').promises;"#,
    ),
    ("util/types", r#"module.exports = require('util').types;"#),
    (
        "assert/strict",
        r#"module.exports = require('assert').strict;"#,
    ),
    (
        "dns/promises",
        r#"module.exports = require('dns').promises;"#,
    ),
    (
        "https",
        r#"module.exports = require('http').create('https:');"#,
    ),
    (
        "constants",
        r#"module.exports = {...require('os').constants.errno, ...require('os').constants.signals, ...require('fs').constants};"#,
    ),
    (
        "perf_hooks",
        r#"module.exports = {performance: globalThis.performance, PerformanceObserver: class { observe() {} disconnect() {} }, constants: {}};"#,
    ),
    (
        "tty",
        r#"module.exports = {isatty: () => false, ReadStream: class {}, WriteStream: class {}};"#,
    ),
];
