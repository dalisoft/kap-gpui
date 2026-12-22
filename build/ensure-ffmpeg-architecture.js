'use strict';

const path = require('path');
const fs = require('fs').promises;
const {promisify} = require('util');
const {Arch} = require('electron-builder');
const execFile = promisify(require('child_process').execFile);

// The ffmpeg-static package installs for the build host. Only replace the staged copy
// when cross-packaging, leaving local development and parallel builds alone.
exports.default = async ({arch, packager, appOutDir}) => {
  const target = Arch[arch];
  const machine = target === 'x64' ? 'x86_64' : target;
  const modules = path.join(packager.getResourcesDir(appOutDir), 'app.asar.unpacked/node_modules');
  await execFile('lipo', [path.join(modules, '../dist-js/screen-access.node'), '-verify_arch', machine]);
  const helpers = [
    'aperture/aperture',
    'gifsicle/vendor/gifsicle',
    'mac-open-with/open-with',
    'mac-windows/scripts/MacWindows',
    'mac-windows/scripts/ActivateWindow',
    'macos-audio-devices/audio-devices',
    'node-mac-app-icon/run'
  ];
  await Promise.all(helpers.map(async helper => execFile('lipo', [path.join(modules, helper), '-verify_arch', machine])));
  const binary = path.join(modules, 'ffmpeg-static/ffmpeg');
  const {stdout} = await execFile('lipo', ['-archs', binary]);
  if (stdout.trim().split(/\s+/).includes(machine)) {
    return;
  }

  const directory = await fs.mkdtemp(path.join(appOutDir, 'ffmpeg-'));
  try {
    const replacement = path.join(directory, 'ffmpeg');
    await execFile(process.execPath, [require.resolve('ffmpeg-static/install.js')], {
      // eslint-disable-next-line camelcase
      env: {...process.env, npm_config_arch: target, FFMPEG_BIN: replacement}
    });
    await execFile('lipo', [replacement, '-verify_arch', machine]);
    await fs.rename(replacement, binary);
  } finally {
    await fs.rm(directory, {recursive: true, force: true});
  }
};
