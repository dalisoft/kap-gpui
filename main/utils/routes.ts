import {app, BrowserWindow} from 'electron';
import {is} from 'electron-util';

// Next loads client-only pages after did-finish-load. Wait until the page
// has installed its IPC listeners before sending the initial window data.
export const onRendererReady = (window: BrowserWindow, callback: () => void) => {
  window.webContents.on('ipc-message', (_event, channel) => {
    if (channel === 'kap-renderer-ready') {
      callback();
    }
  });
};

export const loadRoute = (window: BrowserWindow, routeName: string, {openDevTools}: {openDevTools?: boolean} = {}) => {
  if (is.development) {
    window.loadURL(`http://localhost:8000/${routeName}`);
    window.webContents.openDevTools({mode: 'detach'});
  } else {
    window.loadFile(`${app.getAppPath()}/renderer/out/${routeName}.html`);
    if (openDevTools) {
      window.webContents.openDevTools({mode: 'detach'});
    }
  }
};
