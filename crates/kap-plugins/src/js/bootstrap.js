// Runs first in every plugin runtime: event loop, globals and the module loader.
// Returns the functions the Rust side calls. `native` holds the Rust functions.
(function (native) {
  'use strict';
  const info = JSON.parse(native.info);
  const global = globalThis;

  // ---- Event loop -------------------------------------------------------------------------------

  // Rust runs `runTicks` and the promise jobs after every callback, like Node does.
  let ticks = [];
  const timers = new Map();
  // Timers found due together, the first one last. Saves a search of all timers for each.
  let due = [];
  let immediates = [];
  let nextTimer = 1;
  // Pending native operations by id. The process counts as busy while any is referenced.
  const operations = new Map();

  const nextTick = (callback, ...args) => {
    if (typeof callback !== 'function') throw new TypeError('The "callback" argument must be a function');
    ticks.push([callback, args]);
  };

  const guarded = (callback, self, args) => {
    try {
      Reflect.apply(callback, self, args);
    } catch (error) {
      uncaught(error);
    }
  };

  const uncaught = error => {
    if (process.listenerCount && process.listenerCount('uncaughtException') > 0) {
      process.emit('uncaughtException', error, 'uncaughtException');
    } else {
      failure(error);
    }
  };
  let failure = error => native.log('error', describe(error));

  const describe = error => {
    if (error instanceof Error) {
      const title = `${error.name || 'Error'}: ${error.message}`;
      const stack = typeof error.stack === 'string' ? error.stack.trimEnd() : '';
      // QuickJS stacks hold only the frames.
      return stack.startsWith(title) || stack === '' ? stack || title : `${title}\n${stack}`;
    }
    return typeof error === 'string' ? error : require('util').inspect(error);
  };

  const runTicks = () => {
    if (ticks.length === 0) return false;
    const batch = ticks;
    ticks = [];
    for (const [callback, args] of batch) guarded(callback, undefined, args);
    return true;
  };

  class Timeout {
    constructor(callback, delay, args, repeat) {
      if (typeof callback !== 'function') throw new TypeError('The "callback" argument must be a function');
      delay = Number(delay);
      this._delay = delay >= 1 && delay <= 0x7FFFFFFF ? delay : 1;
      this._callback = callback;
      this._args = args;
      this._repeat = repeat;
      this._ref = true;
      this._id = nextTimer++;
      this._due = native.now() + this._delay;
      timers.set(this._id, this);
    }

    ref() { this._ref = true; return this; }
    unref() { this._ref = false; return this; }
    hasRef() { return this._ref; }
    refresh() { this._due = native.now() + this._delay; timers.set(this._id, this); return this; }
    close() { timers.delete(this._id); return this; }
    [Symbol.toPrimitive]() { return this._id; }
  }

  const clear = timer => {
    if (timer === undefined || timer === null) return;
    timers.delete(typeof timer === 'object' ? timer._id : Number(timer));
  };

  // Runs one due timer or the immediates. Returns milliseconds until the next one, 0 when more is
  // due now, or -1 when idle.
  const tick = () => {
    if (immediates.length > 0) {
      const batch = immediates;
      immediates = [];
      for (const item of batch) if (!item.cleared) guarded(item.callback, undefined, item.args);
      return 0;
    }
    const now = native.now();
    if (due.length === 0) {
      let next = Infinity;
      for (const timer of timers.values()) {
        if (timer._due <= now) due.push(timer);
        else if (timer._due < next) next = timer._due;
      }
      if (due.length === 0) return next === Infinity ? -1 : next - now;
      due.sort((a, b) => a._due - b._due).reverse();
    }
    const timer = due.pop();
    // Another callback may have cleared or postponed it.
    if (timers.get(timer._id) === timer && timer._due <= now) {
      if (timer._repeat) timer._due = now + timer._delay;
      else timers.delete(timer._id);
      guarded(timer._callback, timer, timer._args);
    }
    return 0;
  };

  const busy = () => {
    if (ticks.length > 0 || immediates.length > 0) return true;
    for (const timer of timers.values()) if (timer._ref) return true;
    for (const operation of operations.values()) if (operation.ref) return true;
    return false;
  };

  // `handler(type, payload)` gets events for a native operation until `release` is called.
  const listen = (id, handler) => {
    const operation = {
      ref: true,
      handler,
      release: () => operations.delete(id)
    };
    operations.set(id, operation);
    return operation;
  };

  const dispatch = (id, type, payload) => {
    const operation = operations.get(id);
    if (operation) guarded(operation.handler, undefined, [type, payload]);
  };

  // Promise for an operation with one result.
  const promised = id => new Promise((resolve, reject) => {
    const operation = listen(id, (type, payload) => {
      operation.release();
      if (type === 'error') reject(nativeError(payload));
      else resolve(payload);
    });
  });

  const nativeError = json => {
    const {message, ...rest} = JSON.parse(json);
    return Object.assign(new Error(message), rest);
  };

  const define = (name, value) => Object.defineProperty(global, name, {
    value, writable: true, configurable: true, enumerable: false
  });

  // Parsing the modules behind the globals takes longer than most plugins run, so each loads on its
  // first use.
  const defineLazy = (name, load) => Object.defineProperty(global, name, {
    configurable: true,
    enumerable: false,
    get() {
      const value = load();
      define(name, value);
      return value;
    },
    set(value) { define(name, value); }
  });

  define('global', global);
  define('setTimeout', (callback, delay, ...args) => new Timeout(callback, delay, args, false));
  define('setInterval', (callback, delay, ...args) => new Timeout(callback, delay, args, true));
  define('setImmediate', (callback, ...args) => {
    const item = {callback, args, cleared: false, ref() { return this; }, unref() { return this; }, hasRef: () => true};
    immediates.push(item);
    return item;
  });
  define('clearTimeout', clear);
  define('clearInterval', clear);
  define('clearImmediate', item => { if (item) item.cleared = true; });
  define('queueMicrotask', callback => {
    Promise.resolve().then(() => guarded(callback, undefined, []));
  });

  // ---- Module loader ----------------------------------------------------------------------------

  const kap = {native, info, listen, promised, nativeError, describe, define};
  const internal = new Map();

  const requireInternal = (from, name) => {
    // Browser builds of Node modules refer to each other with a trailing slash.
    if (name.endsWith('/')) name = name.slice(0, -1);
    if (name.startsWith('.')) {
      const parts = from.split('/').slice(0, -1);
      for (const part of name.split('/')) {
        if (part === '..') parts.pop();
        else if (part !== '.') parts.push(part);
      }
      name = parts.join('/').replace(/\.js$/, '');
    } else if (from.startsWith('vendor/readable-stream') && name === 'stream') {
      return {};
    }
    if (name === 'process') return process;
    const cached = internal.get(name);
    if (cached) return cached.exports;
    const source = native.internalSource(name);
    if (source === undefined) throw new Error(`Missing internal module ${name}`);
    const module = {exports: {}};
    internal.set(name, module);
    const run = native.evalFunction(
      `(function (exports, require, module, kap, primordials) {${source}\n})`,
      `kap:${name}`
    );
    run.call(module.exports, module.exports, next => requireInternal(name, next), module, kap, primordials);
    return module.exports;
  };
  const require = name => requireInternal('', name);

  // Node's own sources call copies of the built-in methods, e.g. StringPrototypeSlice(text, 1).
  const primordials = new Proxy({}, {
    get(_, name) {
      const match = /^(\w+?)Prototype([A-Z]\w*)$/.exec(String(name));
      if (!match) return undefined;
      const method = global[match[1]].prototype[match[2][0].toLowerCase() + match[2].slice(1)];
      return (self, ...args) => Reflect.apply(method, self, args);
    }
  });

  const process = {
    title: 'Kap',
    platform: info.platform,
    arch: info.arch,
    pid: info.pid,
    ppid: 0,
    env: {...info.env},
    argv: [info.execPath],
    argv0: info.execPath,
    execArgv: [],
    execPath: info.execPath,
    exitCode: undefined,
    // The Node API level the modules here follow, so libraries choose matching code paths.
    version: 'v14.21.3',
    versions: {node: '14.21.3', electron: '13.6.9', modules: '89', kap: info.appVersion},
    release: {name: 'node'},
    config: {variables: {}},
    features: {},
    type: 'browser',
    nextTick,
    cwd: () => info.cwd,
    chdir() { throw new Error('process.chdir() is not supported in plugins'); },
    umask: () => 0o22,
    uptime: () => native.now() / 1000,
    hrtime: Object.assign(previous => {
      const now = native.now();
      let seconds = Math.floor(now / 1000);
      let nanoseconds = Math.floor((now % 1000) * 1e6);
      if (previous) {
        seconds -= previous[0];
        nanoseconds -= previous[1];
        if (nanoseconds < 0) {
          seconds--;
          nanoseconds += 1e9;
        }
      }
      return [seconds, nanoseconds];
    }, {bigint: () => BigInt(Math.floor(native.now() * 1e6))}),
    memoryUsage: () => ({rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0}),
    emitWarning(warning) { native.log('warn', String(warning && warning.message || warning)); },
    exit() { throw new Error('process.exit() is not supported in plugins'); },
    abort() { throw new Error('process.abort() is not supported in plugins'); },
    kill(pid, signal) { return native.kill(pid, String(signal === undefined ? 'SIGTERM' : signal)); },
    binding(name) {
      if (name === 'uv') return {errname: require('os').errorName};
      throw new Error('process.binding() is not supported in plugins');
    }
  };
  if (info.platform !== 'win32') {
    process.getuid = process.geteuid = () => info.uid;
    process.getgid = process.getegid = () => info.gid;
  }
  Object.defineProperty(process, Symbol.toStringTag, {value: 'process'});
  define('process', process);

  const EventEmitter = require('events');
  Object.setPrototypeOf(process, Object.create(EventEmitter.prototype));
  EventEmitter.call(process);

  defineLazy('Buffer', () => require('buffer').Buffer);
  for (const name of [
    'TextEncoder', 'TextDecoder', 'Event', 'EventTarget', 'AbortController', 'AbortSignal',
    'structuredClone', 'crypto', 'atob', 'btoa', 'performance', 'URL', 'URLSearchParams'
  ]) defineLazy(name, () => require('web')[name]);
  const outputStream = level => {
    const {Writable} = require('stream');
    const stream = new Writable({
      write(chunk, _, callback) {
        native.log(level, String(chunk).replace(/\n$/, ''));
        callback();
      }
    });
    return Object.assign(stream, {fd: level === 'info' ? 1 : 2, isTTY: false});
  };
  const lazy = (name, create) => Object.defineProperty(process, name, {
    configurable: true,
    enumerable: true,
    get() {
      const value = create();
      Object.defineProperty(process, name, {value});
      return value;
    }
  });
  lazy('stdout', () => outputStream('info'));
  lazy('stderr', () => outputStream('error'));
  lazy('stdin', () => {
    const {Readable} = require('stream');
    const stream = new Readable({read() { this.push(null); }});
    return Object.assign(stream, {fd: 0, isTTY: false});
  });
  defineLazy('console', () => require('console'));

  const modules = Object.create(null);
  let mainModule;
  Object.defineProperty(process, 'mainModule', {get: () => mainModule, configurable: true, enumerable: false});
  // Export objects of ES modules lowered to CommonJS.
  const esModules = new WeakSet();

  // `path.dirname` for the absolute file names used here, without loading `path`.
  const isWindows = info.platform === 'win32';
  const directoryOf = file => {
    const end = Math.max(file.lastIndexOf('/'), isWindows ? file.lastIndexOf('\\') : -1);
    if (end < 0) return '.';
    // A root keeps its separator.
    return file.slice(0, end === 0 || (isWindows && file[end - 1] === ':') ? end + 1 : end);
  };

  class Module {
    constructor(filename, parent) {
      this.id = filename;
      this.filename = filename;
      this.path = directoryOf(filename);
      this.exports = {};
      this.loaded = false;
      this.children = [];
      this.parent = parent;
      this.paths = [];
      this.require = createRequire(this);
    }
  }

  const loadBuiltin = name => {
    if (name === 'electron') return require('electron');
    if (name === 'module') {
      return Object.assign(Module, {
        Module,
        builtinModules: info.builtinModules,
        _cache: modules,
        _extensions: extensions,
        createRequire: filename => {
          const path = String(filename).startsWith('file:') ? require('url').fileURLToPath(filename) : String(filename);
          return new Module(path).require;
        }
      });
    }
    return require(name);
  };

  const extensions = Object.assign(Object.create(null), {'.js': undefined, '.json': undefined, '.node': undefined});

  const loadFile = (filename, parent) => {
    const cached = modules[filename];
    if (cached) return cached.exports;
    const module = new Module(filename, parent);
    if (parent) parent.children.push(module);
    modules[filename] = module;
    mainModule = mainModule || module;
    let done = false;
    try {
      if (filename.endsWith('.node')) {
        throw new Error(`Native addons are not supported in Kap plugins: ${filename}`);
      }
      const {code, esm, typescript} = native.compileFile(filename);
      if (filename.endsWith('.json')) {
        try {
          module.exports = JSON.parse(code);
        } catch (error) {
          error.message = `${filename}: ${error.message}`;
          throw error;
        }
      } else {
        const helpers = createHelpers(module, typescript);
        if (esm) esModules.add(module.exports);
        const run = native.evalFunction(
          `(function (exports, require, module, __filename, __dirname, __kap) {${code}\n})`,
          filename
        );
        run.call(module.exports, module.exports, module.require, module, filename, module.path, helpers);
      }
      module.loaded = true;
      done = true;
    } finally {
      if (!done) delete modules[filename];
    }
    return module.exports;
  };

  const load = (module, specifier, isImport) => {
    if (typeof specifier !== 'string' || specifier === '') {
      throw new TypeError('The "id" argument must be a non-empty string');
    }
    const resolved = native.resolve(module.filename, specifier, isImport);
    if (resolved.startsWith('builtin:')) return loadBuiltin(resolved.slice(8));
    return loadFile(resolved, module);
  };

  const createRequire = module => {
    const require = specifier => load(module, specifier, false);
    require.resolve = specifier => native.resolve(module.filename, specifier, false).replace(/^builtin:/, '');
    require.resolve.paths = () => null;
    require.cache = modules;
    // In Electron this was the app. The plugin itself is the closest thing.
    Object.defineProperty(require, 'main', {get: () => mainModule, set() {}, enumerable: true});
    require.extensions = extensions;
    return require;
  };

  // `import` of a CommonJS module sees `module.exports` as the default export.
  const namespace = (exports, typescript) => {
    if (exports !== null && (typeof exports === 'object' || typeof exports === 'function')) {
      if (esModules.has(exports)) return exports;
    }
    const result = Object.create(null);
    if (exports !== null && (typeof exports === 'object' || typeof exports === 'function')) {
      const names = new Set([
        ...Object.keys(exports),
        // Classes and functions may carry non-enumerable statics that named imports use.
        ...(typeof exports === 'function' ? Object.getOwnPropertyNames(exports) : [])
      ]);
      for (const name of names) {
        if (name === 'default' || name === '__proto__') continue;
        Object.defineProperty(result, name, {enumerable: true, get: () => exports[name]});
      }
    }
    // Compiled TypeScript and bundled code follow `__esModule`, unlike Node itself.
    const interop = typescript && exports && exports.__esModule && 'default' in exports;
    Object.defineProperty(result, 'default', {
      enumerable: true,
      get: () => interop ? exports.default : exports
    });
    return result;
  };

  const createHelpers = (module, typescript) => {
    const importModule = specifier => namespace(load(module, String(specifier), true), typescript);
    let meta;
    return {
      import: importModule,
      importDynamic: async specifier => {
        specifier = String(specifier);
        if (specifier.startsWith('file:')) specifier = require('url').fileURLToPath(specifier);
        return importModule(specifier);
      },
      exports(module, getters) {
        Object.defineProperty(module.exports, '__esModule', {value: true});
        for (const name of Object.keys(getters)) {
          Object.defineProperty(module.exports, name, {enumerable: true, get: getters[name]});
        }
      },
      star(exports, source) {
        for (const name of Object.keys(source)) {
          if (name === 'default' || Object.prototype.hasOwnProperty.call(exports, name)) continue;
          Object.defineProperty(exports, name, {enumerable: true, configurable: true, get: () => source[name]});
        }
        return source;
      },
      get meta() {
        meta = meta || {
          url: require('url').pathToFileURL(module.filename).href,
          filename: module.filename,
          dirname: module.path,
          resolve: specifier => {
            const path = native.resolve(module.filename, specifier, true);
            return path.startsWith('builtin:') ? `node:${path.slice(8)}` : require('url').pathToFileURL(path).href;
          }
        };
        return meta;
      }
    };
  };

  defineLazy('babelHelpers', () => require('helpers'));

  const context = require('context');
  return {
    dispatch,
    tick,
    runTicks,
    busy,
    invoke: request => {
      failure = error => native.settle(false, describe(error), isCancel(error));
      let promise;
      try {
        promise = Promise.resolve(context.invoke(JSON.parse(request), filename => loadFile(filename)));
      } catch (error) {
        promise = Promise.reject(error);
      }
      promise.then(
        value => native.settle(true, value === undefined ? 'null' : JSON.stringify(value), false),
        error => native.settle(false, describe(error), isCancel(error))
      );
    },
    settled: () => { failure = error => native.log('error', describe(error)); },
    cancel: () => guarded(context.cancel, undefined, [])
  };

  function isCancel(error) {
    return Boolean(error && (error.name === 'CancelError' || error.isCanceled === true));
  }
})
