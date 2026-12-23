'use strict';
const unescape = text => {
  try {
    return decodeURIComponent(text);
  } catch {
    return text.replace(/%([\dA-Fa-f]{2})/g, (_, hex) => String.fromCharCode(Number.parseInt(hex, 16)));
  }
};

const primitive = value => {
  if (typeof value === 'number') return Number.isFinite(value) ? String(value) : '';
  return ['string', 'boolean', 'bigint'].includes(typeof value) ? String(value) : '';
};

const stringify = (object, separator, equals, options) => {
  if (object === null || typeof object !== 'object') return '';
  const encode = (options && options.encodeURIComponent) || module.exports.escape;
  return Object.keys(object).flatMap(key => {
    const values = Array.isArray(object[key]) ? object[key] : [object[key]];
    return values.map(value => `${encode(primitive(key))}${equals || '='}${encode(primitive(value))}`);
  }).join(separator || '&');
};

const parse = (text, separator, equals, options) => {
  const result = Object.create(null);
  if (typeof text !== 'string' || text === '') return result;
  equals = equals || '=';
  const decode = (options && options.decodeURIComponent) || module.exports.unescape;
  const limit = options && typeof options.maxKeys === 'number' ? options.maxKeys : 1000;
  const parts = text.split(separator || '&');
  for (const part of limit > 0 ? parts.slice(0, limit) : parts) {
    if (part === '') continue;
    const index = part.indexOf(equals);
    const [name, content] = index === -1 ? [part, ''] : [part.slice(0, index), part.slice(index + equals.length)];
    const key = decode(name.replace(/\+/g, ' '));
    const value = decode(content.replace(/\+/g, ' '));
    if (!(key in result)) result[key] = value;
    else if (Array.isArray(result[key])) result[key].push(value);
    else result[key] = [result[key], value];
  }
  return result;
};

module.exports = {escape: text => encodeURIComponent(text), unescape, stringify, encode: stringify, parse, decode: parse};
