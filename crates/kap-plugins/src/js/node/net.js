'use strict';
const {Duplex} = require('stream');
const unsupported = () => {
  throw new Error('Raw network sockets are not supported in Kap plugins. Use context.request() or http');
};
const isIPv4 = text => /^(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(\.(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$/.test(text);
const isIPv6 = text => String(text).includes(':') && kap.native.urlParse(`http://[${String(text).split('%')[0]}]/`, undefined) !== undefined;

class Socket extends Duplex {
  connect() { unsupported(); }
}

module.exports = {
  isIPv4,
  isIPv6,
  isIP: text => isIPv4(text) ? 4 : isIPv6(text) ? 6 : 0,
  Socket,
  Stream: Socket,
  Server: class { constructor() { unsupported(); } },
  createServer: unsupported,
  connect: unsupported,
  createConnection: unsupported
};
