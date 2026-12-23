'use strict';
// The `buffer` package with the hot conversions done in Rust.
const base = require('vendor/buffer/index');
const {native} = kap;
const {Buffer} = base;

const normalize = encoding => {
  const name = String(encoding === undefined || encoding === null || encoding === '' ? 'utf8' : encoding).toLowerCase();
  return name === 'utf-8' ? 'utf8' : name;
};
const wrap = bytes => Object.setPrototypeOf(bytes, Buffer.prototype);
// One byte per character.
const fromLatin1 = text => {
  // Rust has no text with half a surrogate pair. Such text is no binary data, so it is rare.
  if (text.isWellFormed()) return native.latin1Encode(text);
  return Uint8Array.from({length: text.length}, (_, index) => text.charCodeAt(index));
};
// The bytes are the code units, in the byte order of every platform Kap runs on.
const toLatin1 = bytes => native.decode('utf-16le', new Uint8Array(new Uint16Array(bytes).buffer), false);
const decoders = {
  latin1: fromLatin1,
  binary: fromLatin1,
  // Half a surrogate pair becomes U+FFFD, as in Node.
  utf8: text => native.utf8Encode(text.toWellFormed()),
  base64: text => native.base64Decode(text),
  base64url: text => native.base64Decode(text),
  hex: text => native.hexDecode(text)
};
const encoders = {
  latin1: toLatin1,
  binary: toLatin1,
  utf8: bytes => native.decode('utf-8', bytes, false),
  base64: bytes => native.base64Encode(bytes, false),
  base64url: bytes => native.base64Encode(bytes, true),
  hex: bytes => native.hexEncode(bytes)
};

const from = Buffer.from;
Buffer.from = function (value, encoding, length) {
  if (typeof value === 'string') {
    const decode = decoders[normalize(encoding)];
    if (decode) return wrap(decode(value));
  }
  return from(value, encoding, length);
};

const isEncoding = Buffer.isEncoding;
Buffer.isEncoding = encoding => normalize(encoding) === 'base64url' || isEncoding(encoding);

const byteLength = Buffer.byteLength;
Buffer.byteLength = (value, encoding) => {
  const decode = typeof value === 'string' && decoders[normalize(encoding)];
  if (!decode) return byteLength(value, encoding);
  return decode === fromLatin1 ? value.length : decode(value).length;
};

const {toString, write} = Buffer.prototype;
const methods = {
  toString(encoding, start, end) {
    const encode = encoders[normalize(encoding)];
    if (!encode) return toString.call(this, encoding, start, end);
    start = Math.max(0, start | 0);
    end = end === undefined ? this.length : Math.min(this.length, end | 0);
    if (end <= start) return '';
    return encode(start === 0 && end === this.length ? this : this.subarray(start, end));
  },
  write(text, offset, length, encoding) {
    if (typeof offset === 'string') [offset, encoding] = [undefined, offset];
    else if (typeof length === 'string') [length, encoding] = [undefined, length];
    offset = offset === undefined ? 0 : offset;
    const room = this.length - offset;
    length = length === undefined ? room : Math.min(length, room);
    if (normalize(encoding) !== 'base64url') return write.call(this, text, offset, length, encoding);
    return Buffer.from(text, encoding).copy(this, offset, 0, length);
  }
};
methods.toLocaleString = methods.toString;
for (const name of Object.keys(methods)) {
  Object.defineProperty(Buffer.prototype, name, {value: methods[name], writable: true, configurable: true});
}

module.exports = {
  ...base,
  Buffer,
  constants: {MAX_LENGTH: base.kMaxLength, MAX_STRING_LENGTH: 0x1FFFFFE8},
  atob: text => Buffer.from(String(text), 'base64').toString('latin1'),
  btoa: text => Buffer.from(String(text), 'latin1').toString('base64')
};
