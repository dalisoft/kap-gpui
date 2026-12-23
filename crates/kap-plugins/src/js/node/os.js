'use strict';
const {info} = kap;
const errno = {EPERM: 1, ENOENT: 2, EIO: 5, EBADF: 9, EACCES: 13, EEXIST: 17, ENOTDIR: 20, EISDIR: 21, EINVAL: 22, EPIPE: 32};
const signals = {SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGFPE: 8, SIGKILL: 9, SIGSEGV: 11, SIGPIPE: 13, SIGALRM: 14, SIGTERM: 15};
Object.assign(signals, info.platform === 'darwin' ?
  {SIGBUS: 10, SIGUSR1: 30, SIGUSR2: 31, SIGCHLD: 20, SIGCONT: 19, SIGSTOP: 17, SIGTSTP: 18} :
  {SIGBUS: 7, SIGUSR1: 10, SIGUSR2: 12, SIGCHLD: 17, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20});
const types = {darwin: 'Darwin', win32: 'Windows_NT', linux: 'Linux'};

module.exports = {
  EOL: info.platform === 'win32' ? '\r\n' : '\n',
  devNull: info.platform === 'win32' ? '\\\\.\\nul' : '/dev/null',
  platform: () => info.platform,
  type: () => types[info.platform] || info.platform,
  arch: () => info.arch,
  release: () => info.release,
  version: () => info.release,
  endianness: () => 'LE',
  homedir: () => info.home,
  tmpdir: () => info.tmp,
  // Not the real name: plugins have no use for it and libraries may send it along.
  hostname: () => 'localhost',
  userInfo: () => ({username: info.user, homedir: info.home, uid: info.uid, gid: info.gid, shell: info.env.SHELL || null}),
  cpus: () => Array.from({length: info.cpus}, () => ({model: '', speed: 0, times: {user: 0, nice: 0, sys: 0, idle: 0, irq: 0}})),
  availableParallelism: () => info.cpus,
  totalmem: () => 8 * (1024 ** 3),
  freemem: () => 4 * (1024 ** 3),
  loadavg: () => [0, 0, 0],
  uptime: () => kap.native.now() / 1000,
  networkInterfaces: () => ({}),
  constants: {signals, errno, priority: {}},
  errorName: code => Object.keys(errno).find(name => errno[name] === Math.abs(code)) || `Unknown system error ${code}`
};
