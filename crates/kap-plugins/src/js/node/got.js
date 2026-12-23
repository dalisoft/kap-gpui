'use strict';
// `context.request`: the got v9 API that plugins were written against, plus the options of later
// versions where they don't conflict (searchParams, json/form objects, responseType).
const EventEmitter = require('events');
const {PassThrough} = require('stream');
const http = require('http');
const zlib = require('zlib');
const {Buffer} = require('buffer');

const RETRY_METHODS = ['GET', 'PUT', 'HEAD', 'DELETE', 'OPTIONS', 'TRACE'];
const RETRY_STATUS = [408, 413, 429, 500, 502, 503, 504];
const RETRY_ERRORS = ['ETIMEDOUT', 'ECONNRESET', 'EADDRINUSE', 'ECONNREFUSED', 'EPIPE', 'ENOTFOUND', 'ENETUNREACH', 'EAI_AGAIN'];

class GotError extends Error {
  constructor(message, error, options) {
    super(message);
    this.name = 'GotError';
    if (error.code !== undefined) this.code = error.code;
    if (options) {
      const url = new URL(options.url);
      Object.assign(this, {host: url.host, hostname: url.hostname, method: options.method, path: url.pathname + url.search, protocol: url.protocol, url: options.url});
      Object.defineProperty(this, 'options', {value: options});
    }
  }
}
class CancelError extends GotError {
  constructor(options) {
    super('Promise was canceled', {}, options);
    this.name = 'CancelError';
  }

  get isCanceled() { return true; }
}
class RequestError extends GotError {
  constructor(error, options) {
    super(error.message, error, options);
    this.name = 'RequestError';
  }
}
class ResponseError extends GotError {
  constructor(name, message, response, options) {
    super(message, {}, options);
    this.name = name;
    this.statusCode = response.statusCode;
    this.statusMessage = response.statusMessage;
    this.headers = response.headers;
    this.body = response.body;
    Object.defineProperty(this, 'response', {value: response});
  }
}
class HTTPError extends ResponseError {
  constructor(response, options) {
    super('HTTPError', `Response code ${response.statusCode} (${response.statusMessage})`, response, options);
  }
}
class ParseError extends ResponseError {
  constructor(error, response, options) {
    super('ParseError', `${error.message} in "${options.url}": \n${String(response.body).slice(0, 77)}...`, response, options);
  }
}
class MaxRedirectsError extends ResponseError {
  constructor(response, options) {
    super('MaxRedirectsError', 'Redirected 10 times. Aborting.', response, options);
  }
}
class TimeoutError extends GotError {
  constructor(event, limit, options) {
    super(`Timeout awaiting '${event}' for ${limit}ms`, {code: 'ETIMEDOUT'}, options);
    this.name = 'TimeoutError';
    this.event = event;
  }
}

const isStream = value => value !== null && typeof value === 'object' && typeof value.pipe === 'function';
const isPlain = value => value !== null && typeof value === 'object' && !Buffer.isBuffer(value) && !isStream(value);
const lowercase = headers => Object.fromEntries(Object.entries(headers || {}).map(([name, value]) => [name.toLowerCase(), value]));

const merge = (base, extra) => ({...base, ...extra, headers: {...lowercase(base && base.headers), ...lowercase(extra && extra.headers)}});

const normalize = (input, options, stream) => {
  if (input !== null && typeof input === 'object' && !(input instanceof URL)) {
    // got({url, ...options}) or got(url.parse(...))
    options = merge(input, options);
    input = input.url || input.href || require('url').format({protocol: 'https:', ...input});
  }
  options = merge({}, options);
  input = String(input);
  const base = options.baseUrl || options.prefixUrl;
  if (base && !/^https?:/i.test(input)) input = `${String(base).replace(/\/$/, '')}/${input.replace(/^\//, '')}`;
  if (!/^[a-z][\w+.-]*:/i.test(input)) input = `https://${input.replace(/^\/\//, '')}`;
  const url = new URL(input);
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw Object.assign(new Error(`Protocol "${url.protocol}" not supported`), {name: 'UnsupportedProtocolError'});
  }
  const query = options.query === undefined ? options.searchParams : options.query;
  if (query) {
    const entries = isPlain(query) && !(query instanceof URLSearchParams) ?
      Object.entries(query).filter(([, value]) => value !== undefined).map(([name, value]) => [name, value === null ? '' : value]) :
      query;
    url.search = new URLSearchParams(entries).toString();
  }

  const {headers} = options;
  const [username, password] = [options.username || decodeURIComponent(url.username), options.password || decodeURIComponent(url.password)];
  const auth = options.auth || (username || password ? `${username}:${password}` : undefined);
  if (auth && !headers.authorization) headers.authorization = `Basic ${Buffer.from(auth).toString('base64')}`;
  url.username = '';
  url.password = '';
  for (const name of Object.keys(headers)) if (headers[name] === undefined || headers[name] === null) delete headers[name];
  if (!('user-agent' in lowercase(options.headers))) headers['user-agent'] = 'got/9.6.0 (https://github.com/sindresorhus/got)';
  if (options.decompress !== false && !headers['accept-encoding']) headers['accept-encoding'] = 'gzip, deflate';

  // v9: `json: true` with the data in `body`. Later versions: the data itself.
  let {body} = options;
  let sends;
  let parseJson = options.responseType === 'json';
  if (options.json !== undefined && options.json !== false) {
    parseJson = parseJson || options.json === true;
    if (options.json !== true) body = options.json;
    if (body !== undefined) sends = 'json';
    if (parseJson && !headers.accept) headers.accept = 'application/json';
  }
  if (options.form !== undefined && options.form !== false) {
    if (options.form !== true) body = options.form;
    if (!isPlain(body)) throw new TypeError('The `body` option must be an Object or Array with the `form` option');
    sends = 'form';
  }
  if (sends === 'json') {
    body = JSON.stringify(body);
    headers['content-type'] = headers['content-type'] || 'application/json';
  } else if (sends === 'form') {
    body = new URLSearchParams(Object.entries(body).filter(([, value]) => value !== undefined)).toString();
    headers['content-type'] = headers['content-type'] || 'application/x-www-form-urlencoded';
  } else if (body instanceof URLSearchParams) {
    body = body.toString();
    headers['content-type'] = headers['content-type'] || 'application/x-www-form-urlencoded';
  } else if (body !== undefined && body !== null && typeof body !== 'string' && !ArrayBuffer.isView(body) && !isStream(body)) {
    throw new TypeError('The `body` option must be a stream.Readable, string or Buffer');
  }
  if (typeof body === 'string') body = Buffer.from(body);
  else if (ArrayBuffer.isView(body)) body = Buffer.from(body.buffer, body.byteOffset, body.byteLength);
  if (isStream(body) && typeof body.getBoundary === 'function' && !headers['content-type']) {
    headers['content-type'] = `multipart/form-data; boundary=${body.getBoundary()}`;
  }

  const method = (options.method || (body === undefined || body === null ? 'GET' : 'POST')).toUpperCase();
  let {retry} = options;
  if (typeof retry === 'number') retry = {limit: retry};
  else if (retry && typeof retry.retries === 'number') retry = {...retry, limit: retry.retries};
  retry = {limit: stream ? 0 : 2, methods: RETRY_METHODS, statusCodes: RETRY_STATUS, errorCodes: RETRY_ERRORS, maxRetryAfter: Infinity, ...retry};
  retry.methods = [...retry.methods].map(name => name.toUpperCase());
  retry.statusCodes = [...retry.statusCodes];

  return {
    ...options,
    url: url.href,
    method,
    headers,
    body,
    parseJson,
    retry,
    timeout: typeof options.timeout === 'number' ? {request: options.timeout} : {...options.timeout},
    encoding: options.responseType === 'buffer' ? null : options.encoding === undefined ? 'utf8' : options.encoding,
    followRedirect: options.followRedirect !== false,
    throwHttpErrors: options.throwHttpErrors !== false
  };
};

// The size of a form-data or file stream, when it is known.
const bodySize = body => new Promise((resolve, reject) => {
  if (body === undefined || body === null) return resolve(0);
  if (Buffer.isBuffer(body)) return resolve(body.length);
  if (typeof body.getLength === 'function') return body.getLength((error, size) => error ? reject(error) : resolve(size));
  if (body instanceof require('fs').ReadStream && typeof body.path === 'string') {
    return require('fs').stat(body.path, (error, stats) => {
      if (error) return reject(error);
      resolve(Math.min(stats.size, body.end + 1) - (body.start || 0));
    });
  }
  resolve(undefined);
});

const progress = (transferred, total) => ({percent: total ? transferred / total : transferred > 0 ? 1 : 0, transferred, total: total === undefined ? null : total});

// One request without retries. `emitter` gets progress, `track` the current request for canceling.
const send = (options, emitter, track) => new Promise((resolve, reject) => {
  const timers = [];
  const redirects = [];
  let {url, method, body} = options;
  const headers = {...options.headers};
  let current;
  const fail = error => {
    for (const timer of timers) clearTimeout(timer);
    if (isStream(body) && body.destroy) body.destroy();
    reject(error instanceof GotError ? error : new RequestError(error, options));
  };
  for (const event of ['request', 'response', 'connect', 'socket', 'send', 'lookup', 'secureConnect']) {
    // The Rust client doesn't report connection phases, so those limits cover the wait for headers.
    const limit = options.timeout[event];
    if (!limit) continue;
    const timer = setTimeout(() => {
      if (event !== 'request' && current && current.res) return;
      const error = new TimeoutError(event, limit, options);
      if (current) current.destroy(error);
      fail(error);
    }, limit);
    timers.push(timer);
  }

  const start = async () => {
    const total = await bodySize(body);
    if (total !== undefined && !headers['content-length'] && !headers['transfer-encoding'] && (total > 0 || !['GET', 'HEAD'].includes(method))) {
      headers['content-length'] = String(total);
    }
    const request = http.request(url, {method, headers});
    current = request;
    if (track(request) === false) return;
    emitter.emit('request', request);
    request.on('error', fail);
    request.on('response', response => {
      if (total !== undefined && uploaded < total) report(total);
      receive(response).catch(fail);
    });
    let uploaded = 0;
    const report = transferred => {
      uploaded = transferred;
      emitter.emit('uploadProgress', progress(uploaded, total));
    };
    report(0);
    if (isStream(body)) {
      body.on('error', error => {
        request.destroy(error);
        fail(error);
      });
      const counter = new (require('stream').Writable)({
        write(chunk, encoding, callback) {
          request.write(chunk, encoding, error => {
            if (!error) report(uploaded + chunk.length);
            callback(error);
          });
        },
        final(callback) {
          request.end();
          callback();
        }
      });
      body.pipe(counter);
    } else if (body && body.length > 0) {
      const size = 256 * 1024;
      const next = offset => {
        if (offset >= body.length) return request.end();
        const chunk = body.subarray(offset, offset + size);
        request.write(chunk, error => {
          if (error || request.destroyed) return;
          report(offset + chunk.length);
          next(offset + chunk.length);
        });
      };
      if (body.length <= size) request.end(body, () => report(body.length));
      else next(0);
    } else {
      request.end();
    }
  };

  const receive = async response => {
    const {statusCode} = response;
    const location = response.headers.location;
    const redirected = options.followRedirect && location && (statusCode === 303 || ([300, 301, 302, 304, 307, 308].includes(statusCode) && ['GET', 'HEAD'].includes(method)) || ([307, 308].includes(statusCode) && !isStream(body)));
    response.requestUrl = options.url;
    response.redirectUrls = redirects;
    response.url = url;
    if (redirected) {
      response.resume();
      if (redirects.length >= 10) throw new MaxRedirectsError(response, options);
      const next = new URL(location, url);
      const previous = new URL(url);
      if (next.host !== previous.host || (previous.protocol === 'https:' && next.protocol === 'http:')) {
        delete headers.authorization;
        delete headers.cookie;
        delete headers.host;
      }
      if (statusCode === 303) {
        method = method === 'HEAD' ? 'HEAD' : 'GET';
        body = undefined;
        for (const name of Object.keys(headers)) if (name.startsWith('content-')) delete headers[name];
      }
      url = next.href;
      redirects.push(url);
      emitter.emit('redirect', response, {...options, url});
      return start();
    }

    const size = Number(response.headers['content-length']) || undefined;
    let downloaded = 0;
    emitter.emit('downloadProgress', progress(0, size));
    response.on('data', chunk => {
      downloaded += chunk.length;
      emitter.emit('downloadProgress', progress(downloaded, size));
    });
    const encoding = response.headers['content-encoding'];
    let output = response;
    if (options.decompress !== false && ['gzip', 'x-gzip', 'deflate'].includes(encoding)) {
      output = response.pipe(zlib.createUnzip());
      response.on('error', error => output.destroy(error));
      delete response.headers['content-encoding'];
    }
    for (const timer of timers) if (options.timeout.request === undefined) clearTimeout(timer);
    resolve({response, output, done: () => { for (const timer of timers) clearTimeout(timer); }, fail});
  };
  start().catch(fail);
});

const read = stream => new Promise((resolve, reject) => {
  const chunks = [];
  stream.on('data', chunk => chunks.push(chunk));
  stream.on('end', () => resolve(Buffer.concat(chunks)));
  stream.on('error', reject);
});

const asPromise = (input, given) => {
  const emitter = new EventEmitter();
  let current;
  let canceled = false;
  let reject;
  let wake;
  let options;

  const attempt = async count => {
    const later = async (error, response) => {
      const {retry} = options;
      if (canceled || isStream(options.body) || count >= retry.limit || !retry.methods.includes(options.method)) return false;
      if (response ? !retry.statusCodes.includes(response.statusCode) : !retry.errorCodes.includes(error.code)) return false;
      let delay = (2 ** count) * 1000 + Math.random() * 100;
      const after = response && response.headers['retry-after'];
      if (after) {
        delay = Number.isNaN(Number(after)) ? Date.parse(after) - Date.now() : Number(after) * 1000;
        if (delay > retry.maxRetryAfter) return false;
      }
      await new Promise(resolve => {
        const timer = setTimeout(resolve, Math.max(1, delay));
        wake = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      return !canceled;
    };

    let response;
    try {
      const result = await send(options, emitter, request => {
        current = request;
        if (canceled) request.destroy();
        return !canceled;
      });
      response = result.response;
      emitter.emit('response', response);
      const aborted = new Promise((_, reject) => current.once('close', () => { if (!response.complete) reject(new Error('The server aborted pending request')); }));
      const data = await Promise.race([read(result.output), aborted]);
      result.done();
      response.rawBody = data;
      response.body = options.encoding === null ? data : data.toString(options.encoding);
    } catch (error) {
      if (await later(error)) return attempt(count + 1);
      throw error instanceof GotError ? error : new RequestError(error, options);
    }
    response.retryCount = count;
    const isOk = response.statusCode >= 200 && response.statusCode <= (options.followRedirect ? 299 : 399);
    if (options.parseJson && response.body !== '') {
      try {
        response.body = JSON.parse(response.body);
      } catch (error) {
        if (isOk) throw new ParseError(error, response, options);
      }
    }
    if (!isOk && response.statusCode !== 304) {
      if (await later(undefined, response)) return attempt(count + 1);
      if (options.throwHttpErrors) throw new HTTPError(response, options);
    }
    return response;
  };

  const promise = new Promise((resolve, fail) => {
    reject = fail;
    options = normalize(input, given);
    // Lets the caller attach listeners first.
    Promise.resolve().then(() => canceled ? undefined : attempt(0)).then(resolve, fail);
  });
  const chain = (convert, accept) => {
    if (accept && options && !options.headers.accept) options.headers.accept = accept;
    return Object.assign(promise.then(convert), {cancel: promise.cancel});
  };
  return Object.assign(promise, {
    cancel() {
      if (canceled) return;
      canceled = true;
      if (wake) wake();
      if (current) current.destroy();
      reject(new CancelError(options));
    },
    get isCanceled() { return canceled; },
    on(event, listener) {
      emitter.on(event, listener);
      return promise;
    },
    json: () => chain(({body}) => typeof body === 'string' ? JSON.parse(body) : body, 'application/json'),
    text: () => chain(({body, rawBody}) => typeof body === 'string' ? body : rawBody.toString()),
    buffer: () => chain(({rawBody}) => rawBody)
  });
};

const asStream = (input, given) => {
  const options = normalize(input, given, true);
  const incoming = new PassThrough();
  const outgoing = new PassThrough();
  const {Duplex} = require('stream');
  if (options.body === undefined && !['GET', 'HEAD'].includes(options.method)) options.body = outgoing;
  const duplex = new Duplex({
    read() { incoming.resume(); },
    write: (chunk, encoding, callback) => outgoing.write(chunk, encoding, callback),
    final: callback => outgoing.end(callback),
    destroy(error, callback) {
      if (current) current.destroy();
      callback(error);
    }
  });
  let current;
  incoming.on('data', chunk => { if (!duplex.push(chunk)) incoming.pause(); });
  incoming.on('end', () => duplex.push(null));
  send(options, duplex, request => {
    current = request;
    return !duplex.destroyed;
  }).then(({response, output, done}) => {
    duplex.emit('response', response);
    if (options.throwHttpErrors && response.statusCode >= 400) throw new HTTPError(response, options);
    output.on('error', error => duplex.destroy(new RequestError(error, options)));
    output.on('end', done);
    output.pipe(incoming);
  }).catch(error => duplex.destroy(error));
  return duplex;
};

const create = defaults => {
  const got = (input, options) => {
    options = merge(defaults, options);
    return options.stream ? asStream(input, options) : asPromise(input, options);
  };
  got.stream = (input, options) => asStream(input, merge(defaults, options));
  for (const method of ['get', 'post', 'put', 'patch', 'head', 'delete']) {
    got[method] = (input, options) => got(input, {...options, method});
    got.stream[method] = (input, options) => got.stream(input, {...options, method});
  }
  got.extend = options => create(merge(defaults, options));
  got.create = options => create(merge(defaults, options.options));
  got.mergeOptions = (...all) => all.reduce(merge);
  got.defaults = {options: defaults};
  return Object.assign(got, {GotError, CancelError, RequestError, HTTPError, ParseError, MaxRedirectsError, TimeoutError});
};

module.exports = create({headers: {}});
