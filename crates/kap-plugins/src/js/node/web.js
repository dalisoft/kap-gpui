'use strict';
// Web globals that Node also has.
const {native} = kap;
const {Buffer, atob, btoa} = require('buffer');

class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(text = '') { return native.utf8Encode(String(text).toWellFormed()); }
  encodeInto(text, target) {
    let read = 0;
    let written = 0;
    for (const character of String(text)) {
      const bytes = native.utf8Encode(character.toWellFormed());
      if (written + bytes.length > target.length) break;
      target.set(bytes, written);
      written += bytes.length;
      read += character.length;
    }
    return {read, written};
  }
}

class TextDecoder {
  constructor(label = 'utf-8', {fatal = false, ignoreBOM = false} = {}) {
    this.encoding = native.encodingName(String(label));
    if (this.encoding === undefined) throw new RangeError(`The "${label}" encoding is not supported`);
    this.fatal = fatal;
    this.ignoreBOM = ignoreBOM;
    Object.defineProperty(this, '_pending', {value: Buffer.alloc(0), writable: true});
  }

  decode(input = new Uint8Array(0), {stream = false} = {}) {
    let bytes = ArrayBuffer.isView(input) ? Buffer.from(input.buffer, input.byteOffset, input.byteLength) : Buffer.from(input);
    if (this._pending.length > 0) bytes = Buffer.concat([this._pending, bytes]);
    this._pending = Buffer.alloc(0);
    if (stream && this.encoding === 'utf-8') {
      // Keep an incomplete trailing character for the next call.
      let start = bytes.length - 1;
      while (start >= 0 && bytes.length - start < 4 && (bytes[start] & 0xC0) === 0x80) start--;
      const lead = start >= 0 ? bytes[start] : 0;
      const size = lead >= 0xF0 ? 4 : lead >= 0xE0 ? 3 : lead >= 0xC0 ? 2 : 1;
      if (size > bytes.length - start) {
        this._pending = Buffer.from(bytes.subarray(start));
        bytes = bytes.subarray(0, start);
      }
    }
    const text = native.decode(this.encoding, bytes, this.fatal);
    if (text === undefined) throw Object.assign(new TypeError('The encoded data was not valid'), {code: 'ERR_ENCODING_INVALID_ENCODED_DATA'});
    return !this.ignoreBOM && text.charCodeAt(0) === 0xFEFF ? text.slice(1) : text;
  }
}

class Event {
  constructor(type, options = {}) {
    this.type = type;
    this.cancelable = Boolean(options.cancelable);
    this.defaultPrevented = false;
    this.target = null;
  }

  preventDefault() { this.defaultPrevented = this.cancelable; }
}

class EventTarget {
  constructor() {
    Object.defineProperty(this, '_listeners', {value: new Map()});
  }

  addEventListener(type, listener, options) {
    const list = this._listeners.get(type) || [];
    if (!list.some(item => item.listener === listener)) list.push({listener, once: Boolean(options && options.once)});
    this._listeners.set(type, list);
  }

  removeEventListener(type, listener) {
    this._listeners.set(type, (this._listeners.get(type) || []).filter(item => item.listener !== listener));
  }

  dispatchEvent(event) {
    event.target = this;
    if (typeof this[`on${event.type}`] === 'function') this[`on${event.type}`](event);
    for (const {listener, once} of [...(this._listeners.get(event.type) || [])]) {
      if (once) this.removeEventListener(event.type, listener);
      if (typeof listener === 'function') listener.call(this, event);
      else listener.handleEvent(event);
    }
    return !event.defaultPrevented;
  }
}

const abortError = () => Object.assign(new Error('The operation was aborted'), {name: 'AbortError', code: 'ABORT_ERR'});

class AbortSignal extends EventTarget {
  constructor() {
    super();
    this.aborted = false;
    this.reason = undefined;
    this.onabort = null;
  }

  throwIfAborted() { if (this.aborted) throw this.reason; }

  static abort(reason) {
    const controller = new AbortController();
    controller.abort(reason);
    return controller.signal;
  }

  static timeout(delay) {
    const controller = new AbortController();
    const error = Object.assign(new Error('The operation timed out'), {name: 'TimeoutError'});
    setTimeout(() => controller.abort(error), delay).unref();
    return controller.signal;
  }
}

class AbortController {
  constructor() { this.signal = new AbortSignal(); }

  abort(reason = abortError()) {
    if (this.signal.aborted) return;
    this.signal.aborted = true;
    this.signal.reason = reason;
    this.signal.dispatchEvent(new Event('abort'));
  }
}

const structuredClone = value => {
  const seen = new Map();
  const remember = (value, copy) => {
    seen.set(value, copy);
    return copy;
  };
  const clone = value => {
    if (typeof value === 'function' || typeof value === 'symbol') {
      throw Object.assign(new Error(`${String(value)} could not be cloned.`), {name: 'DataCloneError'});
    }
    if (value === null || typeof value !== 'object') return value;
    if (seen.has(value)) return seen.get(value);
    if (value instanceof Date) return remember(value, new Date(value.getTime()));
    if (value instanceof RegExp) return remember(value, new RegExp(value.source, value.flags));
    if (value instanceof ArrayBuffer) return remember(value, value.slice(0));
    if (ArrayBuffer.isView(value)) return remember(value, new Uint8Array(value));
    if (value instanceof Map) {
      const copy = remember(value, new Map());
      for (const [key, item] of value) copy.set(clone(key), clone(item));
      return copy;
    }
    if (value instanceof Set) {
      const copy = remember(value, new Set());
      for (const item of value) copy.add(clone(item));
      return copy;
    }
    let copy = {};
    if (Array.isArray(value)) copy = new Array(value.length);
    else if (value instanceof Error) copy = Object.assign(new Error(value.message), {name: value.name, stack: value.stack});
    remember(value, copy);
    for (const key of Object.keys(value)) copy[key] = clone(value[key]);
    return copy;
  };
  return clone(value);
};

const crypto = {
  getRandomValues(array) {
    new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(native.randomBytes(array.byteLength));
    return array;
  },
  randomUUID: () => require('crypto').randomUUID()
};

module.exports = {
  TextEncoder,
  TextDecoder,
  Event,
  EventTarget,
  AbortController,
  AbortSignal,
  structuredClone,
  crypto,
  atob,
  btoa,
  performance: {
    now: () => native.now(),
    timeOrigin: Date.now() - native.now(),
    mark() {},
    measure() {},
    toJSON: () => ({})
  },
  ...require('whatwg-url')
};
