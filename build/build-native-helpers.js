'use strict';

const fs = require('fs');
const path = require('path');
const {execFileSync} = require('child_process');

// Keep the published Intel slices for older macOS versions. The ARM helpers
// implement the commands used by Kap without fetching Swift packages.
const helpers = {
  'open-with': 'mac-open-with/open-with',
  'mac-windows': 'mac-windows/scripts/MacWindows',
  'activate-window': 'mac-windows/scripts/ActivateWindow',
  'audio-devices': 'macos-audio-devices/audio-devices',
  'get-app-icon': 'node-mac-app-icon/run'
};

const build = (name, destination) => {
  const root = path.resolve(__dirname, '..');
  const target = path.join(root, 'node_modules', destination);
  const source = path.join(root, 'native', name, 'Sources', name);
  const files = fs.readdirSync(source).filter(file => file.endsWith('.swift')).map(file => path.join(source, file));
  const archs = execFileSync('lipo', ['-archs', target], {encoding: 'utf8'}).trim().split(/\s+/);
  if (archs.includes('arm64') && files.every(file => fs.statSync(file).mtimeMs < fs.statSync(target).mtimeMs)) {
    return;
  }

  const temp = fs.mkdtempSync(target + '-build-');
  try {
    const arm = path.join(temp, 'arm64');
    const output = path.join(temp, 'universal');
    execFileSync('xcrun', ['swiftc', '-O', '-target', 'arm64-apple-macosx11.0', ...files, '-o', arm], {stdio: 'inherit'});
    execFileSync('lipo', [target, archs.includes('arm64') ? '-replace' : '-create', ...(archs.includes('arm64') ? ['arm64'] : []), arm, '-output', output]);
    execFileSync('lipo', [output, '-verify_arch', 'arm64', 'x86_64']);
    fs.renameSync(output, target);
  } finally {
    fs.rmSync(temp, {recursive: true, force: true});
  }
};

if (process.platform === 'darwin') {
  const root = path.resolve(__dirname, '..');
  const headers = path.resolve(path.dirname(process.execPath), '../include/node');
  fs.mkdirSync(path.join(root, 'dist-js'), {recursive: true});
  execFileSync('xcrun', ['clang', '-arch', 'arm64', '-arch', 'x86_64', '-mmacosx-version-min=10.12',
    '-bundle', '-undefined', 'dynamic_lookup', '-framework', 'CoreGraphics', '-I', headers,
    path.join(root, 'native/screen-access.c'), '-o', path.join(root, 'dist-js/screen-access.node')], {stdio: 'inherit'});

  for (const [name, destination] of Object.entries(helpers)) {
    build(name, destination);
  }
}
