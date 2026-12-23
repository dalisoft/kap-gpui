'use strict';
const net = require('net');
module.exports = {
  connect: net.connect,
  createServer: net.createServer,
  createSecureContext: () => ({}),
  checkServerIdentity: () => undefined,
  TLSSocket: class TLSSocket extends net.Socket {},
  rootCertificates: [],
  DEFAULT_MIN_VERSION: 'TLSv1.2',
  DEFAULT_MAX_VERSION: 'TLSv1.3'
};
