'use strict';
// Runtime helpers that oxc's transforms call.
const settle = (steps, hasError, error) => {
  const suppress = (previous, next) => {
    const result = new Error('An error was suppressed during disposal');
    return Object.assign(result, {name: 'SuppressedError', error: next, suppressed: previous});
  };
  const fail = next => {
    error = hasError ? suppress(error, next) : next;
    hasError = true;
  };
  const run = () => {
    while (steps.length > 0) {
      const {dispose, value, async} = steps.pop();
      try {
        const result = dispose && dispose.call(value);
        if (async) return Promise.resolve(result).catch(fail).then(run);
      } catch (next) {
        fail(next);
      }
    }
    if (hasError) throw error;
  };
  return run();
};
const symbol = name => Symbol[name] || Symbol.for(`Symbol.${name}`);

module.exports = {
  usingCtx() {
    const steps = [];
    const missing = {};
    const add = (async, value) => {
      if (value !== null && value !== undefined) {
        const dispose = (async && value[symbol('asyncDispose')]) || value[symbol('dispose')];
        if (typeof dispose !== 'function') throw new TypeError('Property [Symbol.dispose] is not a function.');
        steps.push({dispose, value, async});
      } else if (async) {
        steps.push({async});
      }
      return value;
    };
    return {
      e: missing,
      u: value => add(false, value),
      a: value => add(true, value),
      d() {
        return settle(steps, this.e !== missing, this.e);
      }
    };
  },
  decorate(decorators, target, key, descriptor) {
    const count = arguments.length;
    let result = count < 3 ? target : descriptor === null ? Object.getOwnPropertyDescriptor(target, key) : descriptor;
    for (let index = decorators.length - 1; index >= 0; index--) {
      const decorator = decorators[index];
      if (decorator) result = (count < 3 ? decorator(result) : count > 3 ? decorator(target, key, result) : decorator(target, key)) || result;
    }
    if (count > 3 && result) Object.defineProperty(target, key, result);
    return result;
  },
  decorateParam: (index, decorator) => (target, key) => decorator(target, key, index),
  decorateMetadata() {},
  defineProperty(object, key, value) {
    Object.defineProperty(object, key, {value, enumerable: true, configurable: true, writable: true});
    return object;
  }
};
