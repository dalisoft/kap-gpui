'use strict';
const {native} = kap;
const {Transform} = require('stream');
const algorithms = ['md5', 'sha1', 'sha224', 'sha256', 'sha384', 'sha512'];

const bytes = (value, encoding) => {
  if (typeof value === 'string') return Buffer.from(value, encoding);
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  throw Object.assign(new TypeError('The "data" argument must be of type string or an instance of Buffer, TypedArray, or DataView'), {code: 'ERR_INVALID_ARG_TYPE'});
};
const output = (result, encoding) => {
  const buffer = Buffer.from(result.buffer, result.byteOffset, result.byteLength);
  return encoding && encoding !== 'buffer' ? buffer.toString(encoding) : buffer;
};
const normalize = algorithm => {
  const name = String(algorithm).toLowerCase().replace(/^rsa-/, '').replace(/^sha-/, 'sha');
  if (!algorithms.includes(name)) throw Object.assign(new Error(`Digest method not supported: ${algorithm}`), {code: 'ERR_CRYPTO_INVALID_DIGEST'});
  return name;
};

class Hash extends Transform {
  constructor(id) {
    super();
    this._id = id;
  }

  _use() {
    if (this._id === undefined) throw Object.assign(new Error('Digest already called'), {code: 'ERR_CRYPTO_HASH_FINALIZED'});
    return this._id;
  }

  update(data, encoding) {
    native.hashUpdate(this._use(), bytes(data, encoding));
    return this;
  }

  digest(encoding) {
    const result = native.hashDigest(this._use());
    this._id = undefined;
    return output(result, encoding);
  }

  copy() { return new Hash(native.hashCopy(this._use())); }

  _transform(chunk, encoding, callback) {
    this.update(chunk, encoding);
    callback();
  }

  _flush(callback) {
    this.push(this.digest());
    callback();
  }
}

const createHmac = (algorithm, key) => new Hash(native.hashCreate(normalize(algorithm), bytes(key)));
const callLater = (callback, create) => process.nextTick(() => {
  let result;
  try {
    result = create();
  } catch (error) {
    return callback(error);
  }
  callback(null, result);
});
const randomBytes = (size, callback) => {
  const create = () => output(native.randomBytes(size));
  return callback ? callLater(callback, create) : create();
};
const randomFillSync = (buffer, offset = 0, size = buffer.byteLength - offset) => {
  new Uint8Array(buffer.buffer, buffer.byteOffset + offset, size).set(native.randomBytes(size));
  return buffer;
};
const pbkdf2Sync = (password, salt, iterations, length, digest) =>
  output(native.pbkdf2(normalize(digest), bytes(password), bytes(salt), iterations, length));

module.exports = {
  createHash: algorithm => new Hash(native.hashCreate(normalize(algorithm), undefined)),
  createHmac,
  Hash,
  Hmac: Hash,
  getHashes: () => [...algorithms],
  getCiphers: () => [],
  getCurves: () => [],
  randomBytes,
  pseudoRandomBytes: randomBytes,
  randomFillSync,
  randomFill(buffer, ...rest) {
    callLater(rest.pop(), () => randomFillSync(buffer, ...rest));
  },
  randomInt(minimum, maximum, callback) {
    if (maximum === undefined || typeof maximum === 'function') [minimum, maximum, callback] = [0, minimum, maximum];
    const range = maximum - minimum;
    if (!(range > 0 && range <= 2 ** 48)) throw new RangeError('The value of "max" is out of range');
    const limit = 2 ** 48 - (2 ** 48 % range);
    const create = () => {
      let value;
      do value = randomBytes(6).readUIntBE(0, 6); while (value >= limit);
      return minimum + (value % range);
    };
    return callback ? callLater(callback, create) : create();
  },
  randomUUID() {
    const data = randomBytes(16);
    data[6] = (data[6] & 0x0F) | 0x40;
    data[8] = (data[8] & 0x3F) | 0x80;
    return data.toString('hex').replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, '$1-$2-$3-$4-$5');
  },
  timingSafeEqual(left, right) {
    left = bytes(left);
    right = bytes(right);
    if (left.length !== right.length) throw new RangeError('Input buffers must have the same byte length');
    let difference = 0;
    for (let index = 0; index < left.length; index++) difference |= left[index] ^ right[index];
    return difference === 0;
  },
  pbkdf2Sync,
  pbkdf2: (password, salt, iterations, length, digest, callback) =>
    callLater(callback, () => pbkdf2Sync(password, salt, iterations, length, digest)),
  constants: {},
  get webcrypto() { return globalThis.crypto; }
};
for (const name of ['createSign', 'createVerify', 'createCipheriv', 'createDecipheriv', 'createPrivateKey', 'createPublicKey', 'createSecretKey', 'createDiffieHellman', 'createECDH', 'generateKeyPair', 'generateKeyPairSync', 'privateDecrypt', 'privateEncrypt', 'publicDecrypt', 'publicEncrypt', 'scrypt', 'scryptSync', 'sign', 'verify']) {
  module.exports[name] = () => {
    throw new Error(`crypto.${name}() is not supported in Kap plugins`);
  };
}
