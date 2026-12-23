'use strict';
const {native} = kap;
const {Transform} = require('stream');

const bytes = value => typeof value === 'string' ? Buffer.from(value) : value instanceof ArrayBuffer ? new Uint8Array(value) : value;
// Node allows 4 GiB, but Kap would hold all of it in memory. Uploads and API responses need far less.
const MAX_OUTPUT = 256 * 1024 * 1024;
const run = (operation, data, options) => {
  const {level, maxOutputLength} = options || {};
  // Compressing can't grow data much.
  const limit = maxOutputLength >= 0 ? maxOutputLength : /gzip|deflate/.test(operation) ? Infinity : MAX_OUTPUT;
  const result = native.zlib(operation, bytes(data), level >= 0 ? level : 6, limit);
  return Buffer.from(result.buffer, result.byteOffset, result.byteLength);
};

const constants = {
  Z_NO_FLUSH: 0, Z_PARTIAL_FLUSH: 1, Z_SYNC_FLUSH: 2, Z_FULL_FLUSH: 3, Z_FINISH: 4, Z_BLOCK: 5,
  Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3, Z_BUF_ERROR: -5,
  Z_NO_COMPRESSION: 0, Z_BEST_SPEED: 1, Z_BEST_COMPRESSION: 9, Z_DEFAULT_COMPRESSION: -1, Z_DEFAULT_STRATEGY: 0,
  Z_MIN_WINDOWBITS: 8, Z_MAX_WINDOWBITS: 15, Z_DEFAULT_WINDOWBITS: 15, Z_DEFAULT_CHUNK: 16384
};
module.exports = {constants, ...constants, codes: {}};

for (const name of ['Gzip', 'Gunzip', 'Deflate', 'Inflate', 'DeflateRaw', 'InflateRaw', 'Unzip']) {
  const operation = name[0].toLowerCase() + name.slice(1);
  const compresses = name === 'Gzip' || name.startsWith('Deflate');
  // Collects its input: plugins compress small bodies and decompress API responses. A function, as
  // old libraries call it without `new`.
  const Stream = function (options) {
    if (!(this instanceof Stream)) return new Stream(options);
    Transform.call(this, options);
    this._options = options;
    this._chunks = [];
    this.bytesWritten = 0;
  };
  Object.setPrototypeOf(Stream.prototype, Transform.prototype);
  Object.setPrototypeOf(Stream, Transform);
  Object.assign(Stream.prototype, {
    _transform(chunk, _, callback) {
      this._chunks.push(chunk);
      this.bytesWritten += chunk.length;
      callback();
    },
    _flush(callback) {
      let result;
      try {
        if (compresses || this.bytesWritten > 0) result = run(operation, Buffer.concat(this._chunks), this._options);
      } catch (error) {
        return callback(error);
      }
      callback(null, result);
    },
    flush(...args) {
      const callback = args.pop();
      if (typeof callback === 'function') process.nextTick(callback);
    },
    close(callback) {
      this.destroy();
      if (callback) process.nextTick(callback);
    }
  });
  module.exports[name] = Stream;
  module.exports[`create${name}`] = options => new Stream(options);
  module.exports[`${operation}Sync`] = (data, options) => run(operation, data, options);
  module.exports[operation] = (data, options, callback) => {
    if (typeof options === 'function') [options, callback] = [undefined, options];
    process.nextTick(() => {
      let result;
      try {
        result = run(operation, data, options);
      } catch (error) {
        return callback(error);
      }
      callback(null, result);
    });
  };
}
