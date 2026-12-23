'use strict';
const custom = Symbol.for('nodejs.util.inspect.custom');
const promisifyCustom = Symbol.for('nodejs.util.promisify.custom');
const tag = value => Object.prototype.toString.call(value).slice(8, -1);
const isObject = value => value !== null && typeof value === 'object';

const quote = text => `'${JSON.stringify(text).slice(1, -1).replace(/\\"/g, '"').replace(/'/g, '\\\'')}'`;

const inspect = (value, options, depth) => {
  // The old form is inspect(value, showHidden, depth).
  if (typeof options === 'boolean') options = depth === undefined ? {} : {depth};
  options = {depth: 2, maxArrayLength: 100, breakLength: 80, ...options};
  if (options.depth === null) options.depth = Infinity;
  const seen = [];
  const visit = (value, depth) => {
    if (typeof value === 'string') return quote(value);
    if (typeof value === 'bigint') return `${value}n`;
    if (Object.is(value, -0)) return '-0';
    if (typeof value === 'symbol') return value.toString();
    if (typeof value === 'function') {
      const isClass = /^class\b/.test(Function.prototype.toString.call(value));
      const label = `[${isClass ? 'class' : 'Function'}${value.name ? `${isClass ? '' : ':'} ${value.name}` : ' (anonymous)'}]`;
      return Object.keys(value).length > 0 ? `${label} ${members(value, depth)}` : label;
    }
    if (!isObject(value)) return String(value);
    if (typeof value[custom] === 'function') {
      const result = value[custom](options.depth - depth, options, inspect);
      if (result !== value) return typeof result === 'string' ? result : visit(result, depth);
    }
    if (seen.includes(value)) return '[Circular *1]';
    seen.push(value);
    try {
      return members(value, depth);
    } finally {
      seen.pop();
    }
  };
  const members = (value, depth) => {
    const kind = tag(value);
    const name = value.constructor && value.constructor.name;
    if (value instanceof Error) {
      const extra = Object.keys(value).filter(key => key !== 'stack' && key !== 'message');
      const text = kap.describe(value);
      return extra.length === 0 ? text : `${text} {${extra.map(key => ` ${key}: ${visit(value[key], depth + 1)}`)} }`;
    }
    if (kind === 'Date') return Number.isNaN(value.getTime()) ? 'Invalid Date' : value.toISOString();
    if (kind === 'RegExp') return String(value);
    if (kind === 'Promise') return 'Promise {}';
    if (Buffer.isBuffer(value)) {
      const hex = value.toString('hex', 0, 50).replace(/(..)(?=.)/g, '$1 ');
      return `<Buffer ${hex}${value.length > 50 ? ` ... ${value.length - 50} more bytes` : ''}>`;
    }
    if (depth > options.depth && Reflect.ownKeys(value).length > (Array.isArray(value) ? 1 : 0)) return Array.isArray(value) ? '[Array]' : `[${name || 'Object'}]`;
    const list = Array.isArray(value) || (ArrayBuffer.isView(value) && kind !== 'DataView');
    const next = item => visit(item, depth + 1);
    let parts = [];
    let prefix = '';
    if (list) {
      const length = Math.min(value.length, options.maxArrayLength);
      parts = Array.from({length}, (_, index) => index in value ? next(value[index]) : '<empty>');
      if (value.length > length) parts.push(`... ${value.length - length} more items`);
      if (!Array.isArray(value)) prefix = `${name}(${value.length}) `;
    } else if (value instanceof Map) {
      parts = [...value].map(([key, item]) => `${next(key)} => ${next(item)}`);
      prefix = `Map(${value.size}) `;
    } else if (value instanceof Set) {
      parts = [...value].map(next);
      prefix = `Set(${value.size}) `;
    } else if (typeof value !== 'function') {
      if (Object.getPrototypeOf(value) === null) prefix = '[Object: null prototype] ';
      else if (name && name !== 'Object') prefix = `${name} `;
    }
    const symbols = Object.getOwnPropertySymbols(value).filter(key => Object.prototype.propertyIsEnumerable.call(value, key));
    for (const key of [...Object.keys(value), ...symbols]) {
      if (list && /^\d+$/.test(String(key))) continue;
      const label = typeof key === 'symbol' ? `[${key.toString()}]` : /^[A-Za-z_$][\w$]*$/.test(key) ? key : quote(key);
      const property = Object.getOwnPropertyDescriptor(value, key);
      parts.push(`${label}: ${property && property.get ? (property.set ? '[Getter/Setter]' : '[Getter]') : next(value[key])}`);
    }
    const [open, close] = list ? ['[', ']'] : ['{', '}'];
    if (parts.length === 0) return `${prefix}${open}${close}`;
    const line = `${prefix}${open} ${parts.join(', ')} ${close}`;
    if (line.length <= options.breakLength && !line.includes('\n')) return line;
    return `${prefix}${open}\n  ${parts.join(',\n').replace(/\n/g, '\n  ')}\n${close}`;
  };
  return visit(value, 0);
};
Object.assign(inspect, {custom, defaultOptions: {}, colors: {}, styles: {}});

const format = (...args) => {
  let index = 0;
  let text = '';
  if (typeof args[0] === 'string') {
    index = 1;
    text = args.length === 1 ? args[0] : args[0].replace(/%([sdifjoOc%])/g, (match, type) => {
      if (type === '%') return '%';
      if (index >= args.length) return match;
      const value = args[index++];
      switch (type) {
        case 's': return typeof value === 'string' ? value : isObject(value) ? inspect(value, {depth: 0}) : String(value);
        case 'd': return isObject(value) ? 'NaN' : String(Number(value));
        case 'i': return isObject(value) ? 'NaN' : String(Number.parseInt(value, 10));
        case 'f': return String(Number.parseFloat(value));
        case 'j':
          try {
            return JSON.stringify(value);
          } catch {
            return '[Circular]';
          }
        case 'c': return '';
        default: return inspect(value, {depth: type === 'o' ? 4 : 2});
      }
    });
  }
  const rest = args.slice(index).map(value => typeof value === 'string' ? value : inspect(value));
  return (index > 0 ? [text, ...rest] : rest).join(' ');
};

const promisify = original => {
  if (typeof original !== 'function') throw new TypeError('The "original" argument must be of type function');
  if (original[promisifyCustom]) return original[promisifyCustom];
  const wrapped = function (...args) {
    return new Promise((resolve, reject) => {
      original.call(this, ...args, (error, value) => {
        if (error) reject(error);
        else resolve(value);
      });
    });
  };
  Object.setPrototypeOf(wrapped, Object.getPrototypeOf(original));
  return Object.defineProperties(wrapped, Object.getOwnPropertyDescriptors(original));
};
promisify.custom = promisifyCustom;

const viewOf = name => value => ArrayBuffer.isView(value) && tag(value) === name;
const boxOf = name => value => isObject(value) && tag(value) === name;
const types = {
  isDate: boxOf('Date'),
  isRegExp: boxOf('RegExp'),
  isMap: value => value instanceof Map,
  isSet: value => value instanceof Set,
  isWeakMap: value => value instanceof WeakMap,
  isWeakSet: value => value instanceof WeakSet,
  isPromise: value => value instanceof Promise,
  isNativeError: value => value instanceof Error,
  isProxy: () => false,
  isExternal: () => false,
  isModuleNamespaceObject: () => false,
  isArgumentsObject: boxOf('Arguments'),
  isBoxedPrimitive: value => isObject(value) && ['Number', 'String', 'Boolean', 'Symbol', 'BigInt'].includes(tag(value)),
  isNumberObject: boxOf('Number'),
  isStringObject: boxOf('String'),
  isBooleanObject: boxOf('Boolean'),
  isSymbolObject: boxOf('Symbol'),
  isAsyncFunction: value => typeof value === 'function' && tag(value).startsWith('Async'),
  isGeneratorFunction: value => typeof value === 'function' && tag(value).endsWith('GeneratorFunction'),
  isGeneratorObject: boxOf('Generator'),
  isArrayBuffer: boxOf('ArrayBuffer'),
  isSharedArrayBuffer: boxOf('SharedArrayBuffer'),
  isAnyArrayBuffer: value => isObject(value) && ['ArrayBuffer', 'SharedArrayBuffer'].includes(tag(value)),
  isArrayBufferView: ArrayBuffer.isView,
  isDataView: boxOf('DataView'),
  isTypedArray: value => ArrayBuffer.isView(value) && tag(value) !== 'DataView',
  isUint8Array: value => value instanceof Uint8Array,
  isUint16Array: viewOf('Uint16Array'),
  isUint32Array: viewOf('Uint32Array'),
  isInt32Array: viewOf('Int32Array'),
  isFloat64Array: viewOf('Float64Array')
};

const isDeepStrictEqual = (left, right, seen = []) => {
  if (Object.is(left, right)) return true;
  if (!isObject(left) || !isObject(right)) return false;
  if (tag(left) !== tag(right) || Object.getPrototypeOf(left) !== Object.getPrototypeOf(right)) return false;
  if (Array.isArray(seen) && seen.some(([a, b]) => a === left && b === right)) return true;
  const next = [...(Array.isArray(seen) ? seen : []), [left, right]];
  const same = (a, b) => isDeepStrictEqual(a, b, next);
  if (left instanceof Date) return left.getTime() === right.getTime();
  if (left instanceof RegExp) return String(left) === String(right);
  if (left instanceof Error && (left.message !== right.message || left.name !== right.name)) return false;
  if (left instanceof Map) {
    if (left.size !== right.size || ![...left].every(([key, value]) => right.has(key) && same(value, right.get(key)))) return false;
  } else if (left instanceof Set) {
    if (left.size !== right.size || ![...left].every(value => right.has(value) || [...right].some(other => same(value, other)))) return false;
  }
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length &&
    keys.every(key => Object.prototype.hasOwnProperty.call(right, key) && same(left[key], right[key]));
};

module.exports = {
  inspect,
  format,
  formatWithOptions: (_, ...args) => format(...args),
  promisify,
  types,
  isDeepStrictEqual: (left, right) => isDeepStrictEqual(left, right),
  callbackify: original => function (...args) {
    const callback = args.pop();
    original.apply(this, args).then(
      value => process.nextTick(callback, null, value),
      error => process.nextTick(callback, error || new Error('Promise was rejected with a falsy value'))
    );
  },
  inherits(constructor, parent) {
    Object.defineProperty(constructor, 'super_', {value: parent, writable: true, configurable: true});
    Object.setPrototypeOf(constructor.prototype, parent.prototype);
  },
  deprecate(callback, message) {
    let warned = false;
    const deprecated = function (...args) {
      if (!warned) {
        warned = true;
        kap.native.log('debug', `DeprecationWarning: ${message}`);
      }
      return new.target ? Reflect.construct(callback, args, new.target) : callback.apply(this, args);
    };
    Object.setPrototypeOf(deprecated, callback);
    if (callback.prototype) deprecated.prototype = callback.prototype;
    return deprecated;
  },
  debuglog: () => Object.assign(() => {}, {enabled: false}),
  debug: () => Object.assign(() => {}, {enabled: false}),
  // eslint-disable-next-line no-control-regex
  stripVTControlCharacters: text => String(text).replace(/\u001B\[[\d;]*[A-Za-z]/g, ''),
  toUSVString: text => String(text).toWellFormed(),
  getSystemErrorName: code => require('os').errorName(code),
  _extend: (target, source) => Object.assign(target, source),
  get TextEncoder() { return globalThis.TextEncoder; },
  get TextDecoder() { return globalThis.TextDecoder; },
  isArray: Array.isArray,
  isBoolean: value => typeof value === 'boolean',
  isBuffer: value => Buffer.isBuffer(value),
  isDate: types.isDate,
  isError: value => value instanceof Error,
  isFunction: value => typeof value === 'function',
  isNull: value => value === null,
  isNullOrUndefined: value => value === null || value === undefined,
  isNumber: value => typeof value === 'number',
  isObject,
  isPrimitive: value => !isObject(value) && typeof value !== 'function',
  isRegExp: types.isRegExp,
  isString: value => typeof value === 'string',
  isSymbol: value => typeof value === 'symbol',
  isUndefined: value => value === undefined
};
