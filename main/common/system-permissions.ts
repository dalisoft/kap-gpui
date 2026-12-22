import {systemPreferences, shell, dialog, app} from 'electron';
const {ensureDockIsShowing} = require('../utils/dock');

let isDialogShowing = false;

const promptSystemPreferences = (options: {message: string; detail: string; systemPreferencesPath: string}) => async ({hasAsked}: {hasAsked?: boolean} = {}) => {
  if (isDialogShowing) {
    // A menu bar click can arrive while the alert is behind another app.
    app.focus({steal: true});
    return false;
  }

  if (hasAsked) {
    return false;
  }

  isDialogShowing = true;
  try {
    await ensureDockIsShowing(async () => {
      app.focus({steal: true});
      const {response} = await dialog.showMessageBox({
        type: 'warning',
        buttons: ['Open System Settings', 'Cancel'],
        defaultId: 0,
        message: options.message,
        detail: options.detail,
        cancelId: 1
      });

      if (response === 0) {
        await openSystemPreferences(options.systemPreferencesPath);
      }
    });
  } finally {
    isDialogShowing = false;
  }

  return false;
};

export const openSystemPreferences = async (path: string) => shell.openExternal(`x-apple.systempreferences:com.apple.preference.security?${path}`);

// Microphone

const getMicrophoneAccess = () => systemPreferences.getMediaAccessStatus('microphone');

const microphoneFallback = promptSystemPreferences({
  message: 'Kap cannot access the microphone.',
  detail: 'Allow Kap to use the microphone in System Settings, then try again.',
  systemPreferencesPath: 'Privacy_Microphone'
});

export const ensureMicrophonePermissions = async (fallback = microphoneFallback) => {
  const access = getMicrophoneAccess();

  if (access === 'granted') {
    return true;
  }

  if (access !== 'denied') {
    const granted = await systemPreferences.askForMediaAccess('microphone');

    if (granted) {
      return true;
    }

    return fallback({hasAsked: true});
  }

  return fallback();
};

export const hasMicrophoneAccess = () => getMicrophoneAccess() === 'granted';

// Screen Capture (10.15 and newer)

type ScreenAccess = (request: boolean) => boolean;
const screenAccess: ScreenAccess = request => require('../screen-access.node')(request);

let permissionTimer: NodeJS.Timeout | undefined;

export const cancelScreenAccessWait = () => {
  if (permissionTimer) {
    clearInterval(permissionTimer);
    permissionTimer = undefined;
  }
};

export const ensureScreenCapturePermissions = (closeOverlay: () => void, reopenOverlay: () => void, access = screenAccess) => {
  cancelScreenAccessWait();
  if (access(false)) {
    return true;
  }

  closeOverlay();
  if (!access(true)) {
    openSystemPreferences('Privacy_ScreenCapture').catch(() => {
      dialog.showErrorBox('Could not open System Settings', 'Allow Kap in Privacy & Security → Screen & System Audio Recording. If prompted, choose Quit & Reopen.');
    });
  }

  // Some macOS versions apply the grant immediately. Others require Quit &
  // Reopen. Stop polling if the user leaves Settings without granting access.
  const deadline = Date.now() + 120_000;
  permissionTimer = setInterval(() => {
    if (access(false)) {
      cancelScreenAccessWait();
      reopenOverlay();
    } else if (Date.now() >= deadline) {
      cancelScreenAccessWait();
    }
  }, 1000);

  // Never begin a recording after the user has switched to Settings.
  return false;
};
