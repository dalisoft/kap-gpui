'use strict';
const {native} = kap;
const {Readable, Writable} = require('stream');
const {promisify} = require('util');
const CHUNK = 64 * 1024;

const toPath = value => {
  if (typeof value === 'string') return value;
  if (value instanceof URL) return require('url').fileURLToPath(value);
  if (ArrayBuffer.isView(value)) return Buffer.from(value).toString();
  throw Object.assign(new TypeError(`The "path" argument must be of type string or an instance of Buffer or URL. Received ${value === null ? 'null' : typeof value}`), {code: 'ERR_INVALID_ARG_TYPE'});
};
const toBuffer = result => Buffer.from(result.buffer, result.byteOffset, result.byteLength);
const encodingOf = options => typeof options === 'string' ? options : options && options.encoding;
const encoded = (buffer, options) => {
  const encoding = encodingOf(options);
  return encoding && encoding !== 'buffer' ? buffer.toString(encoding) : buffer;
};
const toBytes = (data, options) => ArrayBuffer.isView(data) ?
  new Uint8Array(data.buffer, data.byteOffset, data.byteLength) :
  Buffer.from(String(data), encodingOf(options) || 'utf8');
const toMode = (mode, fallback) => typeof mode === 'string' ? Number.parseInt(mode, 8) : mode === undefined || mode === null ? fallback : mode;
const flagOf = (options, fallback) => (options && typeof options === 'object' && options.flag) || fallback;
const seconds = time => time instanceof Date ? time.getTime() / 1000 : Number(time);

const constants = {
  F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1,
  COPYFILE_EXCL: 1, COPYFILE_FICLONE: 2, COPYFILE_FICLONE_FORCE: 4,
  O_RDONLY: 0, O_WRONLY: 1, O_RDWR: 2,
  ...(process.platform === 'darwin' ? {O_CREAT: 512, O_EXCL: 2048, O_TRUNC: 1024, O_APPEND: 8} : {O_CREAT: 64, O_EXCL: 128, O_TRUNC: 512, O_APPEND: 1024}),
  S_IFMT: 61440, S_IFREG: 32768, S_IFDIR: 16384, S_IFLNK: 40960
};
const toFlag = flag => {
  if (typeof flag !== 'number') return flag || 'r';
  const write = (flag & 3) !== 0;
  const base = flag & constants.O_APPEND ? 'a' : flag & constants.O_TRUNC ? 'w' : flag & constants.O_CREAT && write ? 'a' : 'r';
  return base + (flag & constants.O_EXCL ? 'x' : '') + ((flag & 3) === 2 || (base === 'r' && write) ? '+' : '');
};

class Stats {
  constructor(data) {
    Object.assign(this, data);
    for (const name of ['atime', 'mtime', 'ctime', 'birthtime']) this[name] = new Date(data[`${name}Ms`]);
  }

  _is(type) { return (this.mode & constants.S_IFMT) === type; }
  isFile() { return this._is(constants.S_IFREG); }
  isDirectory() { return this._is(constants.S_IFDIR); }
  isSymbolicLink() { return this._is(constants.S_IFLNK); }
  isFIFO() { return this._is(4096); }
  isSocket() { return this._is(49152); }
  isBlockDevice() { return this._is(24576); }
  isCharacterDevice() { return this._is(8192); }
}

class Dirent {
  constructor(name, type) {
    this.name = name;
    Object.defineProperty(this, '_type', {value: type});
  }

  isFile() { return this._type === 'file'; }
  isDirectory() { return this._type === 'directory'; }
  isSymbolicLink() { return this._type === 'link'; }
  isFIFO() { return false; }
  isSocket() { return false; }
  isBlockDevice() { return false; }
  isCharacterDevice() { return false; }
}

const stat = (operation, target, options) => {
  try {
    return new Stats(JSON.parse(native.fs(operation, target)));
  } catch (error) {
    if (options && options.throwIfNoEntry === false && error.code === 'ENOENT') return undefined;
    throw error;
  }
};

// Every operation in its synchronous form. The callback and promise forms are derived from it.
const sync = {
  access: (path, mode = 0) => { native.fs('access', toPath(path), String(mode)); },
  appendFile: (path, data, options) => sync.writeFile(path, data, {...(typeof options === 'object' ? options : {encoding: options}), flag: 'a'}),
  chmod: (path, mode) => { native.fs('chmod', toPath(path), String(toMode(mode))); },
  chown() {},
  lchown() {},
  fchown() {},
  fchmod() {},
  close: fd => { native.fsClose(fd); },
  copyFile: (from, to, mode = 0) => {
    if (mode & constants.COPYFILE_EXCL && exists(to)) {
      throw Object.assign(new Error(`EEXIST: file already exists, copyfile '${from}' -> '${to}'`), {code: 'EEXIST', errno: -17, syscall: 'copyfile', path: from, dest: to});
    }
    native.fs('copyfile', toPath(from), toPath(to));
  },
  fstat: fd => new Stats(JSON.parse(native.fsStat(fd))),
  fsync: fd => { native.fsSync(fd); },
  fdatasync: fd => { native.fsSync(fd); },
  ftruncate: (fd, length = 0) => { native.fsTruncate(fd, length); },
  futimes() {},
  link: (from, to) => { native.fs('link', toPath(from), toPath(to)); },
  lstat: (path, options) => stat('lstat', toPath(path), options),
  mkdir: (path, options) => {
    const recursive = Boolean(options && options.recursive);
    return native.fs(recursive ? 'mkdirp' : 'mkdir', toPath(path), String(toMode(options && typeof options === 'object' ? options.mode : options, 0o777)));
  },
  mkdtemp: prefix => {
    const path = `${prefix}${require('crypto').randomBytes(4).toString('hex').slice(0, 6)}`;
    native.fs('mkdir', path, String(0o700));
    return path;
  },
  open: (path, flag, mode) => native.fsOpen(toPath(path), toFlag(flag), toMode(mode, 0o666)),
  read(fd, buffer, offset, length, position) {
    if (offset !== null && typeof offset === 'object') ({offset, length, position} = offset);
    offset = offset || 0;
    length = length === undefined || length === null ? buffer.byteLength - offset : length;
    const data = native.fsRead(fd, length, typeof position === 'bigint' ? Number(position) : typeof position === 'number' ? position : -1);
    new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength).set(data, offset);
    return data.length;
  },
  readdir(path, options) {
    const entries = JSON.parse(native.fs('readdir', toPath(path)));
    return options && options.withFileTypes ? entries.map(([name, type]) => new Dirent(name, type)) : entries.map(([name]) => name);
  },
  readFile(path, options) {
    if (typeof path !== 'number') return encoded(toBuffer(native.fsReadFile(toPath(path))), options);
    const chunks = [];
    for (;;) {
      const chunk = native.fsRead(path, CHUNK, -1);
      if (chunk.length === 0) return encoded(Buffer.concat(chunks), options);
      chunks.push(chunk);
    }
  },
  readlink: path => native.fs('readlink', toPath(path)),
  realpath: path => native.fs('realpath', toPath(path)),
  rename: (from, to) => { native.fs('rename', toPath(from), toPath(to)); },
  rm(path, {recursive = false, force = false} = {}) {
    try {
      native.fs(recursive ? 'rmrf' : 'unlink', toPath(path));
    } catch (error) {
      if (!force || error.code !== 'ENOENT') throw error;
    }
  },
  rmdir: (path, options) => { native.fs(options && options.recursive ? 'rmrf' : 'rmdir', toPath(path)); },
  stat: (path, options) => stat('stat', toPath(path), options),
  symlink: (target, path) => { native.fs('symlink', toPath(target), toPath(path)); },
  truncate(path, length = 0) {
    const fd = sync.open(path, 'r+');
    try {
      sync.ftruncate(fd, length);
    } finally {
      sync.close(fd);
    }
  },
  unlink: path => { native.fs('unlink', toPath(path)); },
  utimes: (path, atime, mtime) => { native.fs('utimes', toPath(path), JSON.stringify([seconds(atime), seconds(mtime)])); },
  lutimes() {},
  write(fd, data, offset, length, position) {
    let bytes;
    if (typeof data === 'string') {
      // write(fd, string, position, encoding)
      bytes = Buffer.from(data, typeof length === 'string' ? length : 'utf8');
      position = offset;
    } else {
      offset = offset || 0;
      bytes = toBytes(data).subarray(offset, offset + (typeof length === 'number' ? length : data.byteLength - offset));
    }
    native.fsWrite(fd, bytes, typeof position === 'number' ? position : -1);
    return bytes.length;
  },
  writev(fd, buffers, position) {
    return sync.write(fd, Buffer.concat(buffers), 0, undefined, position);
  },
  writeFile(path, data, options) {
    const bytes = toBytes(data, options);
    if (typeof path === 'number') return void native.fsWrite(path, bytes, -1);
    const fd = sync.open(path, flagOf(options, 'w'), options && options.mode);
    try {
      native.fsWrite(fd, bytes, -1);
    } finally {
      sync.close(fd);
    }
  }
};
const exists = path => {
  try {
    sync.access(path);
    return true;
  } catch {
    return false;
  }
};

const fs = {constants, ...constants, Stats, Dirent, existsSync: exists, promises: {constants}};
for (const name of Object.keys(sync)) {
  const run = sync[name];
  fs[`${name}Sync`] = run;
  fs[name] = (...args) => {
    const callback = args.pop();
    if (typeof callback !== 'function') throw Object.assign(new TypeError('The "cb" argument must be of type function'), {code: 'ERR_INVALID_ARG_TYPE'});
    setImmediate(() => {
      let result;
      try {
        result = run(...args);
      } catch (error) {
        return callback(error);
      }
      // read() and write() also pass the buffer.
      if (name === 'read' || name === 'write') callback(null, result, args[1]);
      else callback(null, result);
    });
  };
  fs.promises[name] = async (...args) => {
    await new Promise(resolve => setImmediate(resolve));
    return run(...args);
  };
}
fs.exists = (path, callback) => setImmediate(() => callback(exists(path)));
Object.defineProperty(fs.exists, promisify.custom, {value: async path => exists(path)});
Object.defineProperty(fs.read, promisify.custom, {value: async (fd, buffer, ...rest) => ({bytesRead: sync.read(fd, buffer, ...rest), buffer})});
Object.defineProperty(fs.write, promisify.custom, {value: async (fd, buffer, ...rest) => ({bytesWritten: sync.write(fd, buffer, ...rest), buffer})});
fs.realpath.native = fs.realpath;
fs.realpathSync.native = fs.realpathSync;

class FileHandle {
  constructor(fd) { this.fd = fd; }
  async read(buffer, ...rest) { return {bytesRead: sync.read(this.fd, buffer, ...rest), buffer}; }
  async write(buffer, ...rest) { return {bytesWritten: sync.write(this.fd, buffer, ...rest), buffer}; }
  async readFile(options) { return sync.readFile(this.fd, options); }
  async writeFile(data, options) { sync.writeFile(this.fd, data, options); }
  async appendFile(data, options) { sync.writeFile(this.fd, data, options); }
  async stat() { return sync.fstat(this.fd); }
  async truncate(length) { sync.ftruncate(this.fd, length); }
  async sync() { sync.fsync(this.fd); }
  async close() { sync.close(this.fd); }
  createReadStream(options) { return new ReadStream(null, {...options, fd: this.fd}); }
  createWriteStream(options) { return new WriteStream(null, {...options, fd: this.fd}); }
}
fs.promises.open = async (...args) => new FileHandle(sync.open(...args));

function ReadStream(path, options) {
  if (!(this instanceof ReadStream)) return new ReadStream(path, options);
  options = typeof options === 'string' ? {encoding: options} : {...options};
  Readable.call(this, {highWaterMark: options.highWaterMark || CHUNK, encoding: options.encoding, autoDestroy: options.autoClose !== false, emitClose: true, signal: options.signal});
  this.path = path === null || path === undefined ? path : toPath(path);
  this.fd = options.fd === undefined ? null : options.fd;
  this.flags = options.flags || 'r';
  this.mode = options.mode;
  this.start = options.start;
  this.end = options.end === undefined ? Infinity : options.end;
  this.pos = options.start;
  this.bytesRead = 0;
}
Object.setPrototypeOf(ReadStream.prototype, Readable.prototype);
Object.setPrototypeOf(ReadStream, Readable);
Object.assign(ReadStream.prototype, {
  _construct(callback) { openStream(this, callback); },
  _read(size) {
    setImmediate(() => {
      if (this.destroyed) return;
      const wanted = Math.min(size, CHUNK, this.end - (this.start || 0) + 1 - this.bytesRead);
      let data;
      try {
        data = wanted > 0 ? toBuffer(native.fsRead(this.fd, wanted, this.pos === undefined ? -1 : this.pos)) : Buffer.alloc(0);
      } catch (error) {
        return this.destroy(error);
      }
      this.bytesRead += data.length;
      if (this.pos !== undefined) this.pos += data.length;
      this.push(data.length > 0 ? data : null);
    });
  },
  _destroy(error, callback) { closeStream(this, error, callback); },
  close(callback) { closeWith(this, callback); }
});

function WriteStream(path, options) {
  if (!(this instanceof WriteStream)) return new WriteStream(path, options);
  options = typeof options === 'string' ? {encoding: options} : {...options};
  Writable.call(this, {highWaterMark: options.highWaterMark, decodeStrings: true, defaultEncoding: options.encoding || 'utf8', autoDestroy: options.autoClose !== false, emitClose: true, signal: options.signal});
  this.path = path === null || path === undefined ? path : toPath(path);
  this.fd = options.fd === undefined ? null : options.fd;
  this.flags = options.flags || 'w';
  this.mode = options.mode;
  this.pos = options.start;
  this.bytesWritten = 0;
}
Object.setPrototypeOf(WriteStream.prototype, Writable.prototype);
Object.setPrototypeOf(WriteStream, Writable);
Object.assign(WriteStream.prototype, {
  _construct(callback) { openStream(this, callback); },
  _write(chunk, _, callback) {
    try {
      native.fsWrite(this.fd, chunk, this.pos === undefined ? -1 : this.pos);
    } catch (error) {
      return callback(error);
    }
    this.bytesWritten += chunk.length;
    if (this.pos !== undefined) this.pos += chunk.length;
    callback();
  },
  _destroy(error, callback) { closeStream(this, error, callback); },
  close(callback) {
    if (callback) this.once('close', callback);
    this.end();
  }
});

const openStream = (stream, callback) => {
  if (stream.fd !== null) return callback();
  setImmediate(() => {
    try {
      stream.fd = sync.open(stream.path, stream.flags, stream.mode);
    } catch (error) {
      return callback(error);
    }
    callback();
    stream.emit('open', stream.fd);
    stream.emit('ready');
  });
};
const closeStream = (stream, error, callback) => {
  if (stream.fd !== null) {
    try {
      sync.close(stream.fd);
    } catch (closeError) {
      error = error || closeError;
    }
    stream.fd = null;
  }
  callback(error);
};
const closeWith = (stream, callback) => {
  if (callback) stream.once('close', callback);
  stream.destroy();
};

const unsupported = name => () => {
  throw new Error(`fs.${name}() is not supported in Kap plugins`);
};
module.exports = Object.assign(fs, {
  ReadStream,
  WriteStream,
  FileReadStream: ReadStream,
  FileWriteStream: WriteStream,
  createReadStream: (path, options) => new ReadStream(path, options),
  createWriteStream: (path, options) => new WriteStream(path, options),
  watch: unsupported('watch'),
  watchFile: unsupported('watchFile'),
  unwatchFile() {},
  opendir: unsupported('opendir'),
  opendirSync: unsupported('opendirSync')
});
