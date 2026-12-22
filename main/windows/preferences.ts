import {BrowserWindow} from 'electron';

import {ipcMain as ipc} from 'electron-better-ipc';
import {loadRoute, onRendererReady} from '../utils/routes';
import {track} from '../common/analytics';
import {windowManager} from './manager';

let prefsWindow: BrowserWindow | undefined;

export type PreferencesWindowOptions = any;

const openPrefsWindow = async (options?: PreferencesWindowOptions) => {
  track('preferences/opened');
  windowManager.cropper?.close();

  if (prefsWindow) {
    if (options) {
      ipc.callRenderer(prefsWindow, 'options', options);
    }

    prefsWindow.show();
    return prefsWindow;
  }

  prefsWindow = new BrowserWindow({
    title: 'Preferences',
    width: 480,
    height: 480,
    resizable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    titleBarStyle: 'hiddenInset',
    show: false,
    frame: false,
    transparent: true,
    vibrancy: 'window',
    webPreferences: {
      nodeIntegration: true,
      enableRemoteModule: true,
      contextIsolation: false
    }
  });

  const titlebarHeight = 85;
  prefsWindow.setSheetOffset(titlebarHeight);

  prefsWindow.on('close', () => {
    prefsWindow = undefined;
  });

  const window = prefsWindow;
  await new Promise<void>(resolve => {
    onRendererReady(window, resolve);
    loadRoute(window, 'preferences');
  });

  if (options) {
    ipc.callRenderer(prefsWindow, 'options', options);
  }

  await new Promise<void>(resolve => {
    const unsubscribe = ipc.answerRenderer(window, 'preferences-ready', () => {
      unsubscribe();
      resolve();
    });
    window.once('closed', unsubscribe);
    ipc.callRenderer(window, 'mount');
  });

  prefsWindow.show();
  return prefsWindow;
};

const closePrefsWindow = () => {
  if (prefsWindow) {
    prefsWindow.close();
  }
};

ipc.answerRenderer('open-preferences', openPrefsWindow);

windowManager.setPreferences({
  open: openPrefsWindow,
  close: closePrefsWindow
});
