'use strict';
const EventEmitter = require('vendor/events/events');

module.exports = Object.assign(EventEmitter, {
  errorMonitor: Symbol('events.errorMonitor'),
  captureRejectionSymbol: Symbol.for('nodejs.rejection'),
  captureRejections: false,
  setMaxListeners(count, ...targets) {
    for (const target of targets) if (target.setMaxListeners) target.setMaxListeners(count);
  },
  // Async iterator over an event's argument lists.
  on(emitter, event) {
    const queue = [];
    const waiting = [];
    let failure;
    const listener = (...args) => {
      if (waiting.length > 0) waiting.shift().resolve({value: args, done: false});
      else queue.push(args);
    };
    const fail = error => {
      if (waiting.length > 0) waiting.shift().reject(error);
      else failure = error;
    };
    emitter.on(event, listener);
    emitter.on('error', fail);
    return {
      next() {
        if (queue.length > 0) return Promise.resolve({value: queue.shift(), done: false});
        if (failure) return Promise.reject(failure);
        return new Promise((resolve, reject) => waiting.push({resolve, reject}));
      },
      return() {
        emitter.removeListener(event, listener);
        emitter.removeListener('error', fail);
        for (const item of waiting) item.resolve({value: undefined, done: true});
        return Promise.resolve({value: undefined, done: true});
      },
      [Symbol.asyncIterator]() { return this; }
    };
  }
});
