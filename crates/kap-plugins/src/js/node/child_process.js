'use strict';
const {native, listen, nativeError} = kap;
const EventEmitter = require('events');
const {Readable, Writable} = require('stream');
const {promisify} = require('util');
const {signals} = require('os').constants;

const signalName = number => Object.keys(signals).find(name => signals[name] === number) || null;
const toBuffer = result => Buffer.from(result.buffer, result.byteOffset, result.byteLength);

const parse = (args, options) => {
  if (args !== undefined && args !== null && !Array.isArray(args)) [args, options] = [[], args];
  return [(args || []).map(String), {...options}];
};

const prepare = (file, args, options) => {
  if (typeof file !== 'string' || file === '') {
    throw Object.assign(new TypeError('The "file" argument must be a non-empty string'), {code: 'ERR_INVALID_ARG_TYPE'});
  }
  if (options.shell) {
    const command = [file, ...args].join(' ');
    if (process.platform === 'win32') {
      file = typeof options.shell === 'string' ? options.shell : process.env.COMSPEC || 'cmd.exe';
      args = ['/d', '/s', '/c', command];
    } else {
      file = typeof options.shell === 'string' ? options.shell : '/bin/sh';
      args = ['-c', command];
    }
  }
  let stdio = options.stdio === undefined || options.stdio === null ? 'pipe' : options.stdio;
  if (!Array.isArray(stdio)) stdio = [stdio, stdio, stdio];
  stdio = [0, 1, 2].map(index => stdio[index] === undefined || stdio[index] === null ? 'pipe' : stdio[index]);
  const kinds = stdio.map((kind, index) => {
    if (kind === 'overlapped') return 'pipe';
    if (['pipe', 'ignore', 'inherit'].includes(kind)) return kind;
    if (kind === index || kind === process.stdin || kind === process.stdout || kind === process.stderr) return 'inherit';
    if (kind === 'ipc') throw new Error('IPC with child processes is not supported in Kap plugins');
    const fd = typeof kind === 'number' ? kind : kind.fd;
    if (typeof fd === 'number') return fd;
    throw Object.assign(new TypeError(`The argument 'stdio' is invalid. Received ${String(kind)}`), {code: 'ERR_INVALID_ARG_VALUE'});
  });
  const env = {};
  const source = options.env || process.env;
  // Includes inherited keys, as in Node.
  for (const key in source) if (source[key] !== undefined) env[key] = String(source[key]);
  return {
    file,
    args,
    argv0: options.argv0,
    cwd: options.cwd instanceof URL ? require('url').fileURLToPath(options.cwd) : options.cwd,
    env,
    stdio: kinds,
    // cmd.exe has its own quoting rules.
    verbatim: Boolean(options.windowsVerbatimArguments || (options.shell && process.platform === 'win32'))
  };
};

class ChildProcess extends EventEmitter {
  constructor(spec) {
    super();
    this.killed = false;
    this.exitCode = null;
    this.signalCode = null;
    this.connected = false;
    this.spawnfile = spec.file;
    this.spawnargs = [spec.argv0 || spec.file, ...spec.args];
    this.stdin = spec.stdio[0] === 'pipe' ? this._createInput() : null;
    this._held = {stdout: 0, stderr: 0};
    this.stdout = spec.stdio[1] === 'pipe' ? this._createOutput('stdout') : null;
    this.stderr = spec.stdio[2] === 'pipe' ? this._createOutput('stderr') : null;
    this.stdio = [this.stdin, this.stdout, this.stderr];
    this._open = 1 + (this.stdout ? 1 : 0) + (this.stderr ? 1 : 0);
    try {
      const started = JSON.parse(native.spawn(JSON.stringify(spec)));
      this._id = started.id;
      this.pid = started.pid;
    } catch (error) {
      // Reported later, as the caller has no listeners yet.
      Object.assign(error, {spawnargs: spec.args});
      process.nextTick(() => {
        if (this.stdin) this.stdin.destroy();
        for (const stream of [this.stdout, this.stderr]) if (stream) stream.push(null);
        this.emit('error', error);
        process.nextTick(() => this.emit('close', -2, null));
      });
      return;
    }
    this._operation = listen(this._id, (type, payload) => this._event(type, payload));
    process.nextTick(() => this.emit('spawn'));
  }

  _createInput() {
    return new Writable({
      write: (chunk, _, callback) => {
        if (this._id === undefined) return callback();
        this._written = callback;
        native.childWrite(this._id, chunk);
      },
      final: callback => {
        if (this._id !== undefined) native.childCloseInput(this._id);
        callback();
      }
    });
  }

  // The child has to wait while the plugin leaves too much of its output unread.
  _createOutput(name) {
    const stream = new Readable({read: () => this._take(name)});
    return stream.once('close', () => this._take(name));
  }

  _take(name) {
    const size = this._held[name];
    if (size === 0) return;
    this._held[name] = 0;
    native.childTaken(this._id, name, size);
  }

  _event(type, payload) {
    switch (type) {
      case 'stdout':
      case 'stderr':
        this._held[type] += payload.length;
        if (this[type].push(toBuffer(payload)) || this[type].destroyed) this._take(type);
        break;
      case 'stdoutEnd':
      case 'stderrEnd': {
        const stream = this[type.slice(0, 6)];
        stream.push(null);
        // 'close' comes after the data was read, unless nobody reads it.
        this._discardUnread(stream);
        if (stream.destroyed || stream.readableEnded) this._closeOne();
        else stream.once('close', () => this._closeOne());
        break;
      }
      case 'stdin': {
        const written = this._written;
        this._written = undefined;
        if (written) written(payload ? nativeError(payload) : null);
        break;
      }
      case 'exit': {
        const {code, signal} = JSON.parse(payload);
        this.exitCode = code;
        this.signalCode = signal === null ? null : signalName(signal);
        if (this.stdin) this.stdin.destroy();
        this.emit('exit', this.exitCode, this.signalCode);
        process.nextTick(() => {
          for (const stream of [this.stdout, this.stderr]) if (stream) this._discardUnread(stream);
        });
        this._closeOne();
        break;
      }
    }
  }

  _discardUnread(stream) {
    if (stream.readableFlowing === null && stream.listenerCount('readable') === 0) stream.resume();
  }

  _closeOne() {
    if (--this._open > 0) return;
    this._operation.release();
    this.emit('close', this.exitCode, this.signalCode);
  }

  kill(signal = 'SIGTERM') {
    if (this._id === undefined || this.exitCode !== null || this.signalCode !== null) return false;
    const number = typeof signal === 'number' ? signal : signals[signal];
    if (number === undefined && signal !== 0) throw Object.assign(new TypeError(`Unknown signal: ${signal}`), {code: 'ERR_UNKNOWN_SIGNAL'});
    const sent = native.childKill(this._id, number);
    if (sent && number !== 0) this.killed = true;
    return sent;
  }

  ref() { if (this._operation) this._operation.ref = true; }
  unref() { if (this._operation) this._operation.ref = false; }
  disconnect() {}
  send() { throw new Error('IPC with child processes is not supported in Kap plugins'); }
}

const spawn = (file, args, options) => {
  [args, options] = parse(args, options);
  const child = new ChildProcess(prepare(file, args, options));
  if (options.timeout > 0) {
    const timer = setTimeout(() => child.kill(options.killSignal), options.timeout);
    child.once('exit', () => clearTimeout(timer));
  }
  if (options.signal) {
    const abort = () => {
      child.kill(options.killSignal);
      child.emit('error', Object.assign(new Error('The operation was aborted'), {name: 'AbortError', code: 'ABORT_ERR'}));
    };
    if (options.signal.aborted) process.nextTick(abort);
    else options.signal.addEventListener('abort', abort, {once: true});
  }
  return child;
};

const failed = (command, result) => Object.assign(new Error(`Command failed: ${command}${result.stderr && result.stderr.length > 0 ? `\n${String(result.stderr)}` : ''}`), result);

const execFile = (file, ...rest) => {
  const callback = typeof rest[rest.length - 1] === 'function' ? rest.pop() : undefined;
  const [args, given] = parse(...rest);
  const options = {encoding: 'utf8', maxBuffer: 1024 * 1024, killSignal: 'SIGTERM', ...given};
  const child = spawn(file, args, {...options, timeout: 0});
  const output = {stdout: [], stderr: []};
  const sizes = {stdout: 0, stderr: 0};
  let failure;
  let timer;
  for (const name of ['stdout', 'stderr']) {
    if (!child[name]) continue;
    child[name].on('data', chunk => {
      sizes[name] += chunk.length;
      if (sizes[name] > options.maxBuffer) {
        failure = failure || Object.assign(new RangeError(`${name} maxBuffer length exceeded`), {code: 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER'});
        child.kill(options.killSignal);
      } else {
        output[name].push(chunk);
      }
    });
  }
  const result = name => {
    const data = Buffer.concat(output[name]);
    return options.encoding && options.encoding !== 'buffer' ? data.toString(options.encoding) : data;
  };
  let done = false;
  const finish = (error, code, signal) => {
    if (done) return;
    done = true;
    clearTimeout(timer);
    if (!callback) return;
    const [stdout, stderr] = [result('stdout'), result('stderr')];
    const cmd = [file, ...args].join(' ');
    if (!error && (code !== 0 || signal !== null)) error = failed(cmd, {code, killed: child.killed, signal, stderr});
    if (error) Object.assign(error, {cmd, stdout, stderr});
    callback(error || null, stdout, stderr);
  };
  if (options.timeout > 0) timer = setTimeout(() => child.kill(options.killSignal), options.timeout);
  child.on('error', error => finish(error));
  child.on('close', (code, signal) => finish(failure, code, signal));
  return child;
};

const exec = (command, ...rest) => {
  const callback = typeof rest[rest.length - 1] === 'function' ? rest.pop() : undefined;
  return execFile(command, [], {shell: true, ...rest[0]}, callback);
};

for (const run of [exec, execFile]) {
  Object.defineProperty(run, promisify.custom, {
    value(...args) {
      let child;
      const promise = new Promise((resolve, reject) => {
        child = run(...args, (error, stdout, stderr) => error ? reject(error) : resolve({stdout, stderr}));
      });
      return Object.assign(promise, {child});
    }
  });
}

const spawnSync = (file, args, options) => {
  [args, options] = parse(args, options);
  const spec = prepare(file, args, options);
  const input = options.input === undefined || options.input === null ? undefined : typeof options.input === 'string' ? Buffer.from(options.input) : options.input;
  let result;
  try {
    const [status, stdout, stderr] = native.spawnSync(JSON.stringify(spec), input, options.timeout || 0);
    const {pid, code, signal, timedOut} = JSON.parse(status);
    const convert = (data, kind) => {
      if (kind !== 'pipe') return null;
      let buffer = toBuffer(data);
      if (typeof options.maxBuffer === 'number') buffer = buffer.subarray(0, options.maxBuffer);
      return options.encoding && options.encoding !== 'buffer' ? buffer.toString(options.encoding) : buffer;
    };
    result = {pid, status: code, signal: signal === null ? null : signalName(signal), stdout: convert(stdout, spec.stdio[1]), stderr: convert(stderr, spec.stdio[2])};
    const {maxBuffer} = options;
    if (typeof maxBuffer === 'number' && (stdout.length > maxBuffer || stderr.length > maxBuffer)) {
      result.error = Object.assign(new Error(`spawnSync ${file} ENOBUFS`), {code: 'ENOBUFS', errno: process.platform === 'darwin' ? -55 : -105, syscall: `spawnSync ${file}`, path: file, spawnargs: args});
    }
    if (timedOut) result.error = Object.assign(new Error(`spawnSync ${file} ETIMEDOUT`), {code: 'ETIMEDOUT', errno: -60, syscall: `spawnSync ${file}`, path: file, spawnargs: args});
  } catch (error) {
    error.message = error.message.replace(/^spawn /, 'spawnSync ');
    result = {pid: 0, status: null, signal: null, stdout: null, stderr: null, error};
  }
  result.output = [null, result.stdout, result.stderr];
  return result;
};

const execFileSync = (file, args, options) => {
  [args, options] = parse(args, options);
  const result = spawnSync(file, args, options);
  if (result.error) throw Object.assign(result.error, {stdout: result.stdout, stderr: result.stderr});
  if (result.status !== 0) throw failed([file, ...args].join(' '), result);
  return result.stdout;
};

module.exports = {
  ChildProcess,
  spawn,
  spawnSync,
  execFile,
  execFileSync,
  exec,
  execSync: (command, options) => execFileSync(command, [], {shell: true, ...options}),
  fork() { throw new Error('child_process.fork() is not supported in Kap plugins: there is no Node.js to run'); }
};
