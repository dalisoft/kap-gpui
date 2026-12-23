'use strict';
const {format, inspect} = require('util');
const counts = new Map();
const starts = new Map();
let indent = '';
const log = level => (...args) => kap.native.log(level, indent + format(...args).replace(/\n/g, `\n${indent}`));
const info = log('info');
const debug = log('debug');
const error = log('error');

const console = {
  log: info,
  info,
  debug,
  warn: log('warn'),
  error,
  trace: (...args) => debug(`Trace: ${format(...args)}\n${new Error().stack}`),
  dir: (value, options) => info(inspect(value, options)),
  dirxml: info,
  table: info,
  assert: (condition, ...args) => { if (!condition) error('Assertion failed:', ...args); },
  count(label = 'default') {
    counts.set(label, (counts.get(label) || 0) + 1);
    info(`${label}: ${counts.get(label)}`);
  },
  countReset: (label = 'default') => { counts.delete(label); },
  group(...args) {
    if (args.length > 0) info(...args);
    indent += '  ';
  },
  groupEnd() { indent = indent.slice(2); },
  time: (label = 'default') => { starts.set(label, kap.native.now()); },
  timeLog: (label = 'default', ...args) => info(`${label}: ${(kap.native.now() - (starts.get(label) || 0)).toFixed(3)}ms`, ...args),
  timeEnd(label = 'default') {
    console.timeLog(label);
    starts.delete(label);
  }
};
console.groupCollapsed = console.group;
console.Console = function () { return console; };
module.exports = console;
