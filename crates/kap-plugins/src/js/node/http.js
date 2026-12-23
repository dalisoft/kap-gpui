'use strict';
// Node's HTTP client on top of the Rust one. There is no server.
const {native, listen, nativeError} = kap;
const EventEmitter = require('events');
const {Readable, Writable} = require('stream');
const legacyUrl = require('url');

const METHODS = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'PATCH', 'POST', 'PUT', 'PROPFIND', 'PROPPATCH', 'MKCOL', 'COPY', 'MOVE', 'LOCK', 'UNLOCK', 'REPORT', 'SEARCH', 'PURGE'];
const STATUS_CODES = {
  100: 'Continue', 101: 'Switching Protocols', 200: 'OK', 201: 'Created', 202: 'Accepted', 203: 'Non-Authoritative Information',
  204: 'No Content', 205: 'Reset Content', 206: 'Partial Content', 207: 'Multi-Status', 300: 'Multiple Choices', 301: 'Moved Permanently',
  302: 'Found', 303: 'See Other', 304: 'Not Modified', 307: 'Temporary Redirect', 308: 'Permanent Redirect', 400: 'Bad Request',
  401: 'Unauthorized', 402: 'Payment Required', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 406: 'Not Acceptable',
  407: 'Proxy Authentication Required', 408: 'Request Timeout', 409: 'Conflict', 410: 'Gone', 411: 'Length Required',
  412: 'Precondition Failed', 413: 'Payload Too Large', 414: 'URI Too Long', 415: 'Unsupported Media Type', 416: 'Range Not Satisfiable',
  417: 'Expectation Failed', 418: 'I\'m a Teapot', 422: 'Unprocessable Entity', 423: 'Locked', 425: 'Too Early', 426: 'Upgrade Required',
  428: 'Precondition Required', 429: 'Too Many Requests', 431: 'Request Header Fields Too Large', 451: 'Unavailable For Legal Reasons',
  500: 'Internal Server Error', 501: 'Not Implemented', 502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout',
  507: 'Insufficient Storage', 511: 'Network Authentication Required'
};
// Repeated headers that Node keeps only once.
const SINGLE = new Set(['age', 'authorization', 'content-length', 'content-type', 'etag', 'expires', 'from', 'host', 'if-modified-since', 'if-unmodified-since', 'last-modified', 'location', 'max-forwards', 'proxy-authorization', 'referer', 'retry-after', 'server', 'user-agent']);

// Larger bodies are handed over in parts of this size instead of being copied as a whole.
const PART = 256 * 1024;

class Agent extends EventEmitter {
  constructor(options) {
    super();
    this.options = {...options};
    this.maxSockets = this.options.maxSockets || Infinity;
    this.keepAlive = Boolean(this.options.keepAlive);
    this.sockets = {};
    this.requests = {};
    this.freeSockets = {};
  }

  getName() { return ''; }
  destroy() {}
}

// Libraries attach timing and timeout listeners to the socket.
class FakeSocket extends EventEmitter {
  constructor(request, encrypted) {
    super();
    this._request = request;
    this.connecting = true;
    this.encrypted = encrypted;
    this.authorized = encrypted;
    this.destroyed = false;
    this.readable = true;
    this.writable = true;
    this.bytesWritten = 0;
  }

  setTimeout(delay, callback) {
    this._request._setIdle(delay);
    if (callback) this.once('timeout', callback);
    return this;
  }

  setNoDelay() { return this; }
  setKeepAlive() { return this; }
  ref() { return this; }
  unref() { return this; }
  destroy(error) { this._request.destroy(error); }
  getPeerCertificate() { return {}; }
}

class IncomingMessage extends Readable {
  constructor(request, head) {
    super({read() { request._readBody(); }});
    this.req = request;
    this.socket = request.socket;
    this.connection = request.socket;
    this.statusCode = head.status;
    this.statusMessage = head.statusText || STATUS_CODES[head.status] || '';
    this.httpVersion = '1.1';
    this.httpVersionMajor = 1;
    this.httpVersionMinor = 1;
    this.url = '';
    this.method = null;
    this.aborted = false;
    this.complete = false;
    this.rawHeaders = [];
    this.headers = {};
    this.trailers = {};
    this.rawTrailers = [];
    for (const [name, value] of head.headers) {
      const key = name.toLowerCase();
      this.rawHeaders.push(name, value);
      if (key === 'set-cookie') (this.headers[key] = this.headers[key] || []).push(value);
      else if (!(key in this.headers)) this.headers[key] = value;
      else if (!SINGLE.has(key)) this.headers[key] += `${key === 'cookie' ? '; ' : ', '}${value}`;
    }
  }

  setTimeout(delay, callback) {
    this.req.setTimeout(delay, callback);
    return this;
  }

  _destroy(error, callback) {
    if (!this.complete) this.req._abortNative();
    callback(error);
  }
}

const parseOptions = (args, defaults) => {
  let callback;
  let options = {};
  for (const arg of args) {
    if (typeof arg === 'function') {
      callback = arg;
    } else if (typeof arg === 'string') {
      options = {...options, ...legacyUrl.urlToHttpOptions(new URL(arg))};
    } else if (arg instanceof URL) {
      options = {...options, ...legacyUrl.urlToHttpOptions(arg)};
    } else if (arg) {
      // Also takes the options some libraries keep on a prototype.
      for (const key in arg) if (arg[key] !== undefined) options[key] = arg[key];
    }
  }
  return [{...defaults, ...options}, callback];
};

class ClientRequest extends Writable {
  constructor(...args) {
    super({autoDestroy: false, emitClose: false});
    const [options, callback] = parseOptions(args, {});
    const agent = options.agent && options.agent.protocol ? options.agent : undefined;
    this.protocol = options.protocol || (agent && agent.protocol) || 'http:';
    if (this.protocol !== 'http:' && this.protocol !== 'https:') {
      throw Object.assign(new TypeError(`Protocol "${this.protocol}" not supported. Expected "http:"`), {code: 'ERR_INVALID_PROTOCOL'});
    }
    const encrypted = this.protocol === 'https:';
    this.method = String(options.method || 'GET').toUpperCase();
    this.path = options.path || '/';
    this.host = options.hostname || options.host || 'localhost';
    this.agent = options.agent;
    this.aborted = false;
    this.finished = false;
    this.headersSent = false;
    this.res = null;
    this.reusedSocket = false;
    this._headers = new Map();
    this._id = undefined;
    this._closed = false;
    const port = options.port || options.defaultPort;
    const host = this.host.includes(':') && !this.host.startsWith('[') ? `[${this.host}]` : this.host;
    this._origin = `${this.protocol}//${host}${port ? `:${port}` : ''}`;
    if (options.socketPath) throw new Error('Unix sockets are not supported in Kap plugins');
    if (Array.isArray(options.headers)) {
      for (let index = 0; index < options.headers.length; index += 2) this.setHeader(options.headers[index], options.headers[index + 1]);
    } else {
      for (const name of Object.keys(options.headers || {})) this.setHeader(name, options.headers[name]);
    }
    if (options.auth && !this.hasHeader('authorization')) {
      this.setHeader('Authorization', `Basic ${Buffer.from(options.auth).toString('base64')}`);
    }
    if (callback) this.once('response', callback);
    this.socket = new FakeSocket(this, encrypted);
    this.connection = this.socket;
    if (options.timeout) this.setTimeout(options.timeout);
    if (options.signal) {
      const abort = () => this.destroy(Object.assign(new Error('The operation was aborted'), {name: 'AbortError', code: 'ABORT_ERR'}));
      if (options.signal.aborted) process.nextTick(abort);
      else options.signal.addEventListener('abort', abort, {once: true});
    }
    process.nextTick(() => {
      if (this._closed) return;
      this.emit('socket', this.socket);
      // The body is only sent once accepted; the Rust client has no such step.
      if (String(this.getHeader('expect')).toLowerCase() === '100-continue') {
        this.removeHeader('expect');
        this.emit('continue');
      }
    });
  }

  setHeader(name, value) {
    if (value === undefined) throw Object.assign(new TypeError(`Invalid value "undefined" for header "${name}"`), {code: 'ERR_HTTP_INVALID_HEADER_VALUE'});
    if (this.headersSent) throw Object.assign(new Error('Cannot set headers after they are sent to the client'), {code: 'ERR_HTTP_HEADERS_SENT'});
    const values = (Array.isArray(value) ? value : [value]).map(String);
    // eslint-disable-next-line no-control-regex
    if (!/^[\w!#$%&'*+.^`|~-]+$/.test(name) || values.some(text => /[^\t\u0020-\u007E\u0080-\u00FF]/.test(text))) {
      throw Object.assign(new TypeError(`Invalid character in header "${name}"`), {code: 'ERR_INVALID_CHAR'});
    }
    this._headers.set(String(name).toLowerCase(), [name, value]);
    return this;
  }

  getHeader(name) {
    const header = this._headers.get(String(name).toLowerCase());
    return header && header[1];
  }

  getHeaders() { return Object.fromEntries([...this._headers].map(([key, [, value]]) => [key, value])); }
  getHeaderNames() { return [...this._headers.keys()]; }
  getRawHeaderNames() { return [...this._headers.values()].map(([name]) => name); }
  hasHeader(name) { return this._headers.has(String(name).toLowerCase()); }
  removeHeader(name) { this._headers.delete(String(name).toLowerCase()); }
  flushHeaders() {}
  setNoDelay() {}
  setSocketKeepAlive() {}

  setTimeout(delay, callback) {
    if (callback) this.once('timeout', callback);
    this._setIdle(delay);
    return this;
  }

  _setIdle(delay) {
    this._idle = delay;
    this._active();
  }

  _active() {
    clearTimeout(this._idleTimer);
    if (!this._idle || this._closed) return;
    this._idleTimer = setTimeout(() => {
      this.socket.emit('timeout');
      this.emit('timeout');
    }, this._idle);
    this._idleTimer.unref();
  }

  // `body` is the complete body, or undefined to stream it.
  _send(body, streamed) {
    this.headersSent = true;
    if (!streamed && !this.hasHeader('content-length') && !this.hasHeader('transfer-encoding') && (body || !['GET', 'HEAD', 'DELETE', 'OPTIONS'].includes(this.method))) {
      this._headers.set('content-length', ['Content-Length', body ? body.length : 0]);
    }
    const headers = [...this._headers.values()].flatMap(([name, value]) => (Array.isArray(value) ? value : [value]).map(item => [name, String(item)]));
    const url = /^https?:\/\//.test(this.path) ? this.path : this._origin + this.path;
    this._id = native.httpStart(JSON.stringify({url, method: this.method, headers}), body, streamed);
    this._operation = listen(this._id, (type, payload) => this._event(type, payload));
    this._active();
    process.nextTick(() => {
      if (this._closed) return;
      this.socket.connecting = false;
      this.socket.emit('lookup', null, '127.0.0.1', 4, this.host);
      this.socket.emit('connect');
      if (this.socket.encrypted) this.socket.emit('secureConnect');
    });
  }

  _event(type, payload) {
    this._active();
    switch (type) {
      case 'drain': {
        const callback = this._writeCallback;
        this._writeCallback = undefined;
        if (callback) callback();
        break;
      }
      case 'response': {
        const response = new IncomingMessage(this, JSON.parse(payload));
        this.res = response;
        // A server may answer before it read the whole body.
        if (this._writeCallback) this._event('drain');
        if (!this.emit('response', response)) response.resume();
        break;
      }
      case 'data': {
        this._reading = false;
        this.res.push(Buffer.from(payload.buffer, payload.byteOffset, payload.byteLength));
        break;
      }
      case 'end':
        this.res.complete = true;
        this.res.push(null);
        this._close();
        break;
      case 'error': {
        const error = nativeError(payload);
        if (this.res) {
          this.res.aborted = true;
          this.res.emit('aborted');
          this.res.destroy(error);
          this._close();
        } else {
          this._fail(error);
        }
        break;
      }
    }
  }

  _readBody() {
    if (this._reading || this._closed) return;
    this._reading = true;
    native.httpRead(this._id);
  }

  _write(chunk, encoding, callback) {
    if (this._closed || this.res) return callback();
    // `end(data)` without an earlier write sends a plain body with a known length.
    if (!this.headersSent && this._ending) {
      if (chunk.length <= PART) {
        this._send(chunk, false);
        return callback();
      }
      if (!this.hasHeader('content-length') && !this.hasHeader('transfer-encoding')) this.setHeader('Content-Length', chunk.length);
      this._send(undefined, true);
      return this._writeParts(chunk, 0, callback);
    }
    if (!this.headersSent) this._send(undefined, true);
    this.socket.bytesWritten += chunk.length;
    this._writeCallback = callback;
    native.httpWrite(this._id, chunk);
  }

  // Continues after an early response, as the server may still read the rest.
  _writeParts(chunk, offset, callback) {
    if (this._closed || offset >= chunk.length) return callback();
    this._writeCallback = () => this._writeParts(chunk, offset + PART, callback);
    native.httpWrite(this._id, chunk.subarray(offset, offset + PART));
  }

  _final(callback) {
    if (!this._closed) {
      if (this.headersSent) native.httpEnd(this._id);
      else this._send(undefined, false);
    }
    this.finished = true;
    callback();
  }

  end(...args) {
    this._ending = !this.headersSent && this.writableLength === 0;
    return super.end(...args);
  }

  _abortNative() {
    this._close();
  }

  _close() {
    if (this._closed) return;
    this._closed = true;
    // Also after a complete response, or the native side of every request stays until the plugin ends.
    if (this._id !== undefined) native.httpAbort(this._id);
    clearTimeout(this._idleTimer);
    if (this._operation) this._operation.release();
    const callback = this._writeCallback;
    this._writeCallback = undefined;
    if (callback) callback();
    this.socket.destroyed = true;
    process.nextTick(() => {
      this.socket.emit('close', false);
      this.emit('close');
    });
  }

  _fail(error) {
    if (this._closed) return;
    this._close();
    process.nextTick(() => this.emit('error', error));
  }

  abort() {
    if (this.aborted) return;
    this.aborted = true;
    process.nextTick(() => this.emit('abort'));
    this.destroy();
  }

  destroy(error) {
    if (this._closed) return this;
    const response = this.res;
    if (response) {
      response.aborted = true;
      this._close();
      response.emit('aborted');
      response.destroy(error || Object.assign(new Error('aborted'), {code: 'ECONNRESET'}));
    } else {
      this._fail(error || Object.assign(new Error('socket hang up'), {code: 'ECONNRESET'}));
    }
    return this;
  }
}

const create = protocol => {
  const request = (...args) => {
    const [options, callback] = parseOptions(args, {protocol});
    return new ClientRequest(options, callback);
  };
  class ProtocolAgent extends Agent {
    constructor(options) {
      super(options);
      this.protocol = protocol;
      this.defaultPort = protocol === 'https:' ? 443 : 80;
    }
  }
  const unsupported = () => {
    throw new Error('HTTP servers are not supported in Kap plugins. Use context.waitForDeepLink() for OAuth');
  };
  return {
    request,
    get(...args) {
      const outgoing = request(...args);
      outgoing.end();
      return outgoing;
    },
    // Old libraries call it without `new`.
    Agent: new Proxy(ProtocolAgent, {apply: (target, _, args) => new target(...args)}),
    globalAgent: new ProtocolAgent({keepAlive: true}),
    ClientRequest,
    IncomingMessage,
    OutgoingMessage: ClientRequest,
    ServerResponse: class ServerResponse {},
    Server: class Server { constructor() { unsupported(); } },
    createServer: unsupported,
    METHODS,
    STATUS_CODES,
    maxHeaderSize: 16384
  };
};

module.exports = {...create('http:'), create};
