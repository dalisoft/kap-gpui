'use strict';
class AsyncResource {
  constructor(type) { this.type = type; }
  runInAsyncScope(callback, self, ...args) { return callback.apply(self, args); }
  emitDestroy() { return this; }
  asyncId() { return 1; }
  triggerAsyncId() { return 0; }
  bind(callback) { return callback.bind(null); }
  static bind(callback) { return callback; }
}

// Without engine support the store only lasts for the synchronous part of `run`.
class AsyncLocalStorage {
  run(store, callback, ...args) {
    const previous = this._store;
    this._store = store;
    try {
      return callback(...args);
    } finally {
      this._store = previous;
    }
  }

  exit(callback, ...args) { return this.run(undefined, callback, ...args); }
  getStore() { return this._store; }
  enterWith(store) { this._store = store; }
  disable() { this._store = undefined; }
}

const hook = {enable: () => hook, disable: () => hook};
module.exports = {
  AsyncResource,
  AsyncLocalStorage,
  createHook: () => hook,
  executionAsyncId: () => 1,
  triggerAsyncId: () => 0
};
