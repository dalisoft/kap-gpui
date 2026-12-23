'use strict';
const {setTimeout, setInterval, setImmediate, clearTimeout, clearInterval, clearImmediate} = globalThis;
const {promisify} = require('util');

const delay = (time, value, {signal} = {}) => new Promise((resolve, reject) => {
  if (signal && signal.aborted) return reject(signal.reason);
  const timer = setTimeout(() => resolve(value), time);
  if (signal) {
    signal.addEventListener('abort', () => {
      clearTimeout(timer);
      reject(signal.reason);
    }, {once: true});
  }
});
const immediate = value => new Promise(resolve => setImmediate(resolve, value));
Object.defineProperty(setTimeout, promisify.custom, {value: delay});
Object.defineProperty(setImmediate, promisify.custom, {value: immediate});

module.exports = {
  setTimeout,
  setInterval,
  setImmediate,
  clearTimeout,
  clearInterval,
  clearImmediate,
  promises: {
    setTimeout: delay,
    setImmediate: immediate,
    async * setInterval(time, value) {
      for (;;) {
        await delay(time);
        yield value;
      }
    }
  }
};
