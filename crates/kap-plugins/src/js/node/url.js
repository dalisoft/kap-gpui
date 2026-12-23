'use strict';
const legacy = require('vendor/url/url');
const {URL, URLSearchParams} = require('whatwg-url');
const path = require('path');
const windows = process.platform === 'win32';

const fileURLToPath = input => {
  const url = typeof input === 'string' ? new URL(input) : input;
  if (url.protocol !== 'file:') throw Object.assign(new TypeError('The URL must be of scheme file'), {code: 'ERR_INVALID_URL_SCHEME'});
  const pathname = decodeURIComponent(url.pathname);
  if (!windows) return pathname;
  const local = pathname.replace(/\//g, '\\');
  return url.hostname ? `\\\\${url.hostname}${local}` : local.slice(1);
};

const pathToFileURL = input => {
  let absolute = path.resolve(input);
  if (windows) absolute = `/${absolute.replace(/\\/g, '/')}`;
  if (/[\\/]$/.test(input) && !absolute.endsWith('/')) absolute += '/';
  return new URL(`file://${absolute.replace(/[%\\\n\r\t?#]/g, encodeURIComponent)}`);
};

module.exports = {
  ...legacy,
  URL,
  URLSearchParams,
  format(value, options = {}) {
    if (!(value instanceof URL)) return legacy.format(value);
    const url = new URL(value.href);
    if (options.fragment === false) url.hash = '';
    if (options.search === false) url.search = '';
    if (options.auth === false) {
      url.username = '';
      url.password = '';
    }
    return url.href;
  },
  fileURLToPath,
  pathToFileURL,
  domainToASCII(domain) {
    try {
      return new URL(`http://${domain}`).hostname;
    } catch {
      return '';
    }
  },
  domainToUnicode: domain => require('punycode').toUnicode(domain),
  urlToHttpOptions: url => ({
    protocol: url.protocol,
    hostname: url.hostname.replace(/^\[|]$/g, ''),
    hash: url.hash,
    search: url.search,
    pathname: url.pathname,
    path: `${url.pathname}${url.search}`,
    href: url.href,
    ...(url.port === '' ? {} : {port: Number(url.port)}),
    ...(url.username || url.password ? {auth: `${decodeURIComponent(url.username)}:${decodeURIComponent(url.password)}`} : {})
  })
};
