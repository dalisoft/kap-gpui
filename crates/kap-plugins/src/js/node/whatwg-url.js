'use strict';
const {native} = kap;

class URLSearchParams {
  constructor(init = '') {
    Object.defineProperties(this, {_list: {value: [], writable: true}, _url: {value: null, writable: true}});
    if (init === null || init === undefined) return;
    if (typeof init === 'object' || typeof init === 'function') {
      const pairs = typeof init[Symbol.iterator] === 'function' ? [...init] : Object.keys(init).map(key => [key, init[key]]);
      for (const pair of pairs) {
        const items = [...pair];
        if (items.length !== 2) throw new TypeError('Each query pair must be an iterable [name, value] tuple');
        this._list.push(items.map(String));
      }
    } else {
      this._parse(String(init));
    }
  }

  _parse(text) { this._list = JSON.parse(native.formParse(text.startsWith('?') ? text.slice(1) : text)); }
  _changed() { if (this._url) this._url._update('search', this.toString()); }

  append(key, value) {
    this._list.push([String(key), String(value)]);
    this._changed();
  }

  delete(key) {
    this._list = this._list.filter(([name]) => name !== String(key));
    this._changed();
  }

  set(key, value) {
    const index = this._list.findIndex(([name]) => name === String(key));
    if (index === -1) return this.append(key, value);
    this._list = this._list.filter(([name], position) => position <= index || name !== String(key));
    this._list[index] = [String(key), String(value)];
    this._changed();
  }

  sort() {
    this._list.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
    this._changed();
  }

  get(key) {
    const pair = this._list.find(([name]) => name === String(key));
    return pair ? pair[1] : null;
  }

  getAll(key) { return this._list.filter(([name]) => name === String(key)).map(([, value]) => value); }
  has(key) { return this._list.some(([name]) => name === String(key)); }
  forEach(callback, self) { for (const [key, value] of this._list) callback.call(self, value, key, this); }
  * entries() { for (const [key, value] of this._list) yield [key, value]; }
  * keys() { for (const [key] of this._list) yield key; }
  * values() { for (const [, value] of this._list) yield value; }
  [Symbol.iterator]() { return this.entries(); }
  get size() { return this._list.length; }
  toString() { return native.formEncode(JSON.stringify(this._list)); }
  get [Symbol.toStringTag]() { return 'URLSearchParams'; }
}

const parse = (input, base) => {
  const parts = native.urlParse(String(input), base === undefined ? undefined : String(base));
  if (parts === undefined) throw Object.assign(new TypeError(`Invalid URL: ${input}`), {code: 'ERR_INVALID_URL', input: String(input)});
  return JSON.parse(parts);
};

class URL {
  constructor(input, base) {
    Object.defineProperties(this, {
      _parts: {value: parse(input, base), writable: true},
      _params: {value: new URLSearchParams()}
    });
    this._params._parse(this._parts.search);
    this._params._url = this;
  }

  _update(name, value) {
    const parts = native.urlSet(this._parts.href, name, String(value));
    if (parts !== undefined) this._parts = JSON.parse(parts);
  }

  get searchParams() { return this._params; }
  get origin() { return this._parts.origin; }
  toString() { return this._parts.href; }
  toJSON() { return this._parts.href; }
  get [Symbol.toStringTag]() { return 'URL'; }
  [Symbol.for('nodejs.util.inspect.custom')]() { return `URL { href: '${this.href}' }`; }

  static canParse(input, base) {
    return native.urlParse(String(input), base === undefined ? undefined : String(base)) !== undefined;
  }
}
for (const name of ['href', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
  Object.defineProperty(URL.prototype, name, {
    enumerable: true,
    configurable: true,
    get() { return this._parts[name]; },
    set(value) {
      if (name === 'href') this._parts = parse(value);
      else this._update(name, value);
      if (name === 'href' || name === 'search') this._params._parse(this._parts.search);
    }
  });
}

module.exports = {URL, URLSearchParams};
