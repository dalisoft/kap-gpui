'use strict';
const unsupported = () => {
  throw new Error('dns is not supported in Kap plugins');
};
const names = ['lookup', 'lookupService', 'resolve', 'resolve4', 'resolve6', 'resolveCname', 'resolveMx', 'resolveNs', 'resolveSrv', 'resolveTxt', 'reverse', 'setServers', 'getServers'];
const methods = Object.fromEntries(names.map(name => [name, unsupported]));
class Resolver {}
Object.assign(Resolver.prototype, methods);
module.exports = {...methods, Resolver, promises: {...methods, Resolver}, ADDRCONFIG: 32, V4MAPPED: 8};
