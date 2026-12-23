'use strict';
// The parts of Electron's main process API that work without Electron, mapped to the app.
const {native, info} = kap;
const EventEmitter = require('events');

class Notification extends EventEmitter {
  constructor(options = {}) {
    super();
    this.title = options.title || '';
    this.subtitle = options.subtitle || '';
    this.body = options.body || '';
  }

  // Clicks aren't reported, so 'click' and 'action' never fire.
  show() {
    native.host('notify', this.title || info.prettyName, [this.subtitle, this.body].filter(Boolean).join('\n'));
    process.nextTick(() => this.emit('show', {}));
  }

  close() {}
  static isSupported() { return true; }
}

const paths = {
  home: info.home,
  temp: info.tmp,
  userData: info.dataDir,
  appData: info.dataDir,
  exe: info.execPath,
  desktop: `${info.home}/Desktop`,
  documents: `${info.home}/Documents`,
  downloads: `${info.home}/Downloads`,
  music: `${info.home}/Music`,
  pictures: `${info.home}/Pictures`,
  videos: `${info.home}/${info.platform === 'darwin' ? 'Movies' : 'Videos'}`
};

const app = Object.assign(new EventEmitter(), {
  isPackaged: true,
  name: 'Kap',
  getName: () => 'Kap',
  getVersion: () => info.appVersion,
  getLocale: () => (info.env.LANG || 'en-US').split('.')[0].replace('_', '-'),
  getAppPath: () => info.dataDir,
  getPath(name) {
    if (!(name in paths)) throw new Error(`Failed to get '${name}' path`);
    return require('path').normalize(paths[name]);
  },
  isReady: () => true,
  whenReady: () => Promise.resolve(),
  focus() {},
  hide() {},
  quit() { native.log('warn', 'app.quit() is ignored in Kap plugins'); }
});

// There is no dialog service, so the message becomes a notification and the answer is "Cancel".
const cancelIndex = (options = {}) => {
  if (Number.isInteger(options.cancelId)) return options.cancelId;
  const buttons = options.buttons || [];
  const index = buttons.findIndex(label => /^(cancel|no|later|not now)$/i.test(String(label).replace(/&/g, '')));
  return index === -1 ? Math.max(0, buttons.length - 1) : index;
};
const showMessage = args => {
  const options = args[args.length - 1] || {};
  native.host('notify', options.title || info.prettyName, [options.message, options.detail].filter(Boolean).join('\n'));
  return {response: cancelIndex(options), checkboxChecked: false};
};
const dialog = {
  showMessageBox: async (...args) => showMessage(args),
  showMessageBoxSync: (...args) => showMessage(args).response,
  showErrorBox: (title, content) => native.host('notify', String(title), String(content)),
  showOpenDialog: async () => ({canceled: true, filePaths: []}),
  showOpenDialogSync: () => undefined,
  showSaveDialog: async () => ({canceled: true, filePath: undefined}),
  showSaveDialogSync: () => undefined
};

const supported = {
  app,
  dialog,
  Notification,
  clipboard: {
    writeText: text => native.host('copy', String(text), ''),
    write: data => { if (data && data.text !== undefined) native.host('copy', String(data.text), ''); }
  },
  shell: {
    openExternal: async url => { native.host('open', String(url), ''); },
    openPath: async path => {
      native.host('reveal', String(path), '');
      return '';
    },
    showItemInFolder: path => native.host('reveal', String(path), ''),
    beep() {}
  },
  systemPreferences: {
    // Nothing else in Kap listens to these.
    postNotification() {},
    postLocalNotification() {},
    postWorkspaceNotification() {},
    getMediaAccessStatus: () => 'unknown',
    isDarkMode: () => false
  },
  nativeTheme: Object.assign(new EventEmitter(), {shouldUseDarkColors: false, themeSource: 'system'})
};

// Reading an unknown name is fine, as libraries probe for them. Using it fails with a clear message.
const missing = path => new Proxy(function () {}, {
  get: (_, name) => typeof name === 'symbol' || name === 'then' ? undefined : missing(`${path}.${name}`),
  apply() { throw new Error(`Electron's ${path}() is not supported in Kap plugins`); },
  construct() { throw new Error(`Electron's ${path} is not supported in Kap plugins`); }
});
const withFallback = (object, path) => new Proxy(object, {
  get: (target, name) => name in target || typeof name === 'symbol' || name === 'then' ? target[name] : missing(`${path}.${name}`)
});

for (const name of ['clipboard', 'shell', 'systemPreferences', 'dialog', 'app']) supported[name] = withFallback(supported[name], name);
module.exports = new Proxy(supported, {
  get(target, name) {
    if (name in target || typeof name === 'symbol' || ['then', '__esModule', 'default'].includes(name)) return target[name];
    // Undefined in Electron's main process, which is how libraries detect it.
    return name === 'remote' || name === 'ipcRenderer' ? undefined : missing(name);
  }
});
