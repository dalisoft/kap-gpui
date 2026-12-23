'use strict';
// The objects plugins receive, as documented in docs/plugins.md.
const {native, info, promised, listen, nativeError} = kap;
const EventEmitter = require('events');
const isDeepStrictEqual = (a, b) => require('util').isDeepStrictEqual(a, b);

const requests = new Set();
let conversions = [];
let running;
let currentContext;

const own = (object, key) => Object.prototype.hasOwnProperty.call(object, key);
const splitPath = key => String(key).split(/(?<!\\)\./).map(part => part.replace(/\\\./g, '.'));

// The electron-store API over the plugin's config file.
class Config extends EventEmitter {
  constructor(defaults) {
    super();
    Object.defineProperty(this, '_defaults', {value: defaults});
    Object.defineProperty(this, 'events', {value: this});
  }

  get path() { return info.configPath; }
  get store() { return {...JSON.parse(JSON.stringify(this._defaults)), ...JSON.parse(native.configRead())}; }
  set store(value) { this._save(value); }
  get size() { return Object.keys(this.store).length; }

  _save(value) {
    const before = this.store;
    native.configWrite(JSON.stringify(value));
    const after = this.store;
    if (!isDeepStrictEqual(before, after)) this.emit('change', after, before);
  }

  get(key, fallback) {
    let value = this.store;
    for (const part of splitPath(key)) {
      if (value === null || typeof value !== 'object' || !own(value, part)) return fallback;
      value = value[part];
    }
    return value === undefined ? fallback : value;
  }

  set(key, value) {
    if (typeof key !== 'string' && (key === null || typeof key !== 'object')) {
      throw new TypeError(`Expected \`key\` to be of type \`string\` or \`object\`, got ${typeof key}`);
    }
    if (typeof key === 'string' && value === undefined) throw new TypeError('Use `delete()` to clear values');
    const {store} = this;
    for (const [name, item] of typeof key === 'string' ? [[key, value]] : Object.entries(key)) {
      if (item !== undefined && JSON.stringify(item) === undefined) throw new TypeError(`Setting a value of type \`${typeof item}\` for key \`${name}\` is not allowed as it's not supported by JSON`);
      const parts = splitPath(name);
      if (parts.some(part => ['__proto__', 'prototype', 'constructor'].includes(part))) return;
      let target = store;
      for (const part of parts.slice(0, -1)) {
        if (!own(target, part) || target[part] === null || typeof target[part] !== 'object') target[part] = {};
        target = target[part];
      }
      target[parts[parts.length - 1]] = item;
    }
    this._save(store);
  }

  has(key) { return this.get(key) !== undefined; }

  delete(key) {
    const {store} = this;
    const parts = splitPath(key);
    let target = store;
    for (const part of parts.slice(0, -1)) {
      if (target === null || typeof target !== 'object' || !own(target, part)) return;
      target = target[part];
    }
    delete target[parts[parts.length - 1]];
    this._save(store);
  }

  reset(...keys) { for (const key of keys) if (own(this._defaults, key)) this.set(key, this._defaults[key]); }
  clear() { this._save({}); }

  onDidChange(key, callback) {
    return this.onDidAnyChange((after, before) => {
      if (!isDeepStrictEqual(after[key], before[key])) callback(after[key], before[key]);
    });
  }

  onDidAnyChange(callback) {
    this.on('change', callback);
    return () => this.removeListener('change', callback);
  }

  openInEditor() { native.host('openConfig', '', ''); }
  * [Symbol.iterator]() { yield* Object.entries(this.store); }
}

const trackRequest = request => {
  requests.add(request);
  const done = () => requests.delete(request);
  if (typeof request.then === 'function') request.then(done, done);
  else request.once('close', done);
  return request;
};

// Every way to start a request from `context.request`, so cancel() reaches all of them.
const trackedRequest = got => {
  const request = (...args) => trackRequest(got(...args));
  for (const name of Object.keys(got)) {
    if (['get', 'post', 'put', 'patch', 'head', 'delete'].includes(name)) request[name] = (...args) => trackRequest(got[name](...args));
    else if (name === 'extend' || name === 'create') request[name] = options => trackedRequest(got[name](options));
    else if (name === 'stream') request.stream = Object.assign((...args) => trackRequest(got.stream(...args)), got.stream);
    else request[name] = got[name];
  }
  return request;
};

const cancelRequests = () => {
  for (const request of [...requests]) {
    if (request.cancel) request.cancel();
    else request.destroy();
  }
};

const cancelError = () => Object.assign(new Error('Promise was canceled'), {name: 'CancelError', isCanceled: true});

// Loads the HTTP modules on first use: many services never send anything.
let request;
const base = config => ({
  config,
  get request() {
    request = request || trackedRequest(require('got'));
    return request;
  },
  set request(value) { Object.defineProperty(this, 'request', {value, writable: true, enumerable: true, configurable: true}); },
  copyToClipboard: text => native.host('copy', String(text), ''),
  // Clicks aren't reported, so `action` never runs.
  notify: text => native.host('notify', info.prettyName, String(text)),
  openConfigFile: () => config.openInEditor(),
  waitForDeepLink: () => promised(native.hostAsync('deepLink', ''))
});

const exporting = {
  isCanceled: false,
  setProgress: (text, percentage) => native.progress(String(text === undefined ? '' : text), typeof percentage === 'number' && !Number.isNaN(percentage) ? percentage : -1),
  cancel() {
    if (currentContext) currentContext.isCanceled = true;
    native.host('cancel', '', '');
    cancelRequests();
  }
};

const convert = (args, text) => {
  if (!Array.isArray(args)) throw new TypeError('convert() expects an array of ffmpeg arguments');
  let settle;
  let finished = false;
  const promise = new Promise((resolve, reject) => { settle = {resolve, reject}; });
  const operation = listen(native.hostAsync('convert', JSON.stringify({args: args.map(String), text: text === undefined ? 'Converting' : String(text)})), (type, payload) => {
    operation.release();
    finished = true;
    if (type === 'error') settle.reject(nativeError(payload));
    else settle.resolve();
  });
  const cancel = () => {
    if (finished) return;
    finished = true;
    operation.release();
    // The app can only stop ffmpeg together with the whole export.
    native.host('cancel', '', '');
    settle.reject(cancelError());
  };
  conversions.push(cancel);
  return Object.assign(promise, {cancel});
};

const createShare = (config, spec) => Object.assign(base(config), exporting, {
  format: spec.format,
  prettyFormat: spec.prettyFormat,
  defaultFileName: spec.defaultFileName,
  async filePath(options) {
    const type = options && options.fileType;
    return promised(native.hostAsync('filePath', type ? String(type) : ''));
  }
});

const createEdit = (config, spec) => Object.assign(base(config), exporting, {
  inputPath: spec.inputPath,
  outputPath: spec.outputPath,
  exportOptions: spec.exportOptions,
  convert
});

// Record state lives as long as this runtime. The app keeps a JSON copy for `cleanUp`.
let state;
let exportedState = {};
let recordingName;
const serializeState = () => {
  const result = {};
  for (const key of Object.keys(state)) {
    // Plugins also keep handles such as child processes here.
    try {
      const text = JSON.stringify(state[key]);
      if (text !== undefined && text.length < 1024 * 1024) result[key] = JSON.parse(text);
    } catch {}
  }
  return result;
};
const createRecord = (config, spec) => {
  const given = spec.state !== null && typeof spec.state === 'object' ? spec.state : {};
  if (state === undefined) state = {...given};
  // Only what the app changed since the last hook replaces live values.
  else for (const key of Object.keys(given)) if (!isDeepStrictEqual(given[key], exportedState[key])) state[key] = given[key];
  return Object.assign(base(config), {
    state,
    apertureOptions: spec.apertureOptions,
    setRecordingName(name) { recordingName = String(name); }
  });
};

const kinds = {share: 'shareServices', edit: 'editServices', record: 'recordServices'};
const hooks = ['willStartRecording', 'didStartRecording', 'didStopRecording', 'willEnable', 'cleanUp'];

const describe = content => Object.keys(kinds).flatMap(kind => {
  const services = content[kinds[kind]];
  if (services === undefined || services === null) return [];
  if (!Array.isArray(services)) throw new TypeError(`\`${kinds[kind]}\` must be an array`);
  return services.map(service => ({
    kind,
    title: String(service.title),
    formats: kind === 'share' && Array.isArray(service.formats) ? service.formats.map(String) : [],
    configDescription: typeof service.configDescription === 'string' ? service.configDescription : null,
    // Pairs keep the declared order.
    config: Object.entries(service.config || {}).map(([key, schema]) => [key, schema]),
    hooks: hooks.filter(name => typeof service[name] === 'function')
  }));
});

const invoke = async (request, load) => {
  let content = load(request.entry);
  // Bundled ES modules sometimes only have a default export.
  if (content && content.default && !Object.values(kinds).some(name => content[name])) content = content.default;
  if (content === null || (typeof content !== 'object' && typeof content !== 'function')) throw new TypeError('The plugin exports nothing');

  if (request.action === 'describe') {
    return {
      services: describe(content),
      hooks: ['didInstall', 'didConfigChange', 'willUninstall'].filter(name => typeof content[name] === 'function')
    };
  }

  const config = new Config(request.defaults || {});
  if (typeof content.didConfigChange === 'function') {
    config.on('change', (after, before) => {
      Promise.resolve(content.didConfigChange(after, before, config)).catch(error => native.log('error', kap.describe(error)));
    });
  }
  if (request.action === 'didInstall' || request.action === 'willUninstall') {
    await content[request.action](config);
    return;
  }
  if (request.action === 'didConfigChange') {
    await content.didConfigChange(request.after, request.before, config);
    return;
  }

  const service = (content[kinds[request.action]] || []).find(service => String(service.title) === request.service);
  if (!service) throw new Error(`The plugin has no ${request.action} service named “${request.service}”`);

  if (request.action === 'record') {
    recordingName = undefined;
    const context = createRecord(config, request);
    let result;
    if (request.hook === 'cleanUp') {
      const persisted = own(context.state, 'persistedState') ? context.state.persistedState : context.state;
      result = await service.cleanUp(persisted);
    } else {
      result = await service[request.hook](context);
    }
    exportedState = serializeState();
    return {
      enabled: request.hook === 'willEnable' ? Boolean(result) : true,
      state: exportedState,
      recordingName: recordingName === undefined ? null : recordingName
    };
  }

  if (typeof service.action !== 'function') throw new TypeError(`The service “${request.service}” has no \`action\``);
  const context = request.action === 'share' ? createShare(config, request) : createEdit(config, request);
  currentContext = context;
  running = service.action(context);
  await running;
};

// The user canceled: tell the plugin first, so it can clean up in its cancel handlers.
const cancel = () => {
  if (currentContext) currentContext.isCanceled = true;
  if (running && typeof running.cancel === 'function') running.cancel();
  const pending = conversions;
  conversions = [];
  for (const stop of pending) stop();
  cancelRequests();
};

module.exports = {invoke, cancel};
