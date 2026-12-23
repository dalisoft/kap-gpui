'use strict';
/* eslint-disable eqeqeq */
const {inspect, isDeepStrictEqual} = require('util');

class AssertionError extends Error {
  constructor({message, actual, expected, operator}) {
    super(message || `${inspect(actual)} ${operator} ${inspect(expected)}`);
    Object.assign(this, {name: 'AssertionError', code: 'ERR_ASSERTION', generatedMessage: !message, actual, expected, operator});
  }
}

const check = (passed, message, actual, expected, operator) => {
  if (passed) return;
  if (message instanceof Error) throw message;
  throw new AssertionError({message, actual, expected, operator});
};

const loose = (a, b) => {
  if (a == b) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => loose(a[key], b[key]));
};

const matches = (error, expected) => {
  if (expected === undefined) return true;
  if (expected instanceof RegExp) return expected.test(String(error));
  // Classes have a prototype, validation arrow functions don't.
  if (typeof expected === 'function') return expected.prototype === undefined ? expected(error) === true : error instanceof expected;
  return Object.keys(expected).every(key => expected[key] instanceof RegExp ? expected[key].test(error[key]) : isDeepStrictEqual(error[key], expected[key]));
};

const checkThrown = (thrown, expected, message) => {
  if (typeof expected === 'string') [expected, message] = [undefined, expected];
  check(thrown !== undefined, message || 'Missing expected exception.');
  if (!matches(thrown.error, expected)) throw thrown.error;
};

const assert = (value, message) => check(Boolean(value), message, value, true, '==');
Object.assign(assert, {
  AssertionError,
  ok: assert,
  fail(message = 'Failed') { check(false, message); },
  equal: (a, b, message) => check(a == b, message, a, b, '=='),
  notEqual: (a, b, message) => check(a != b, message, a, b, '!='),
  strictEqual: (a, b, message) => check(Object.is(a, b), message, a, b, 'strictEqual'),
  notStrictEqual: (a, b, message) => check(!Object.is(a, b), message, a, b, 'notStrictEqual'),
  deepEqual: (a, b, message) => check(loose(a, b), message, a, b, 'deepEqual'),
  notDeepEqual: (a, b, message) => check(!loose(a, b), message, a, b, 'notDeepEqual'),
  deepStrictEqual: (a, b, message) => check(isDeepStrictEqual(a, b), message, a, b, 'deepStrictEqual'),
  notDeepStrictEqual: (a, b, message) => check(!isDeepStrictEqual(a, b), message, a, b, 'notDeepStrictEqual'),
  match: (text, pattern, message) => check(pattern.test(text), message, text, pattern, 'match'),
  doesNotMatch: (text, pattern, message) => check(!pattern.test(text), message, text, pattern, 'doesNotMatch'),
  ifError(error) { if (error !== null && error !== undefined) throw error; },
  throws(callback, expected, message) {
    let thrown;
    try {
      callback();
    } catch (error) {
      thrown = {error};
    }
    checkThrown(thrown, expected, message);
  },
  doesNotThrow(callback) { callback(); },
  async rejects(promise, expected, message) {
    let thrown;
    try {
      await (typeof promise === 'function' ? promise() : promise);
    } catch (error) {
      thrown = {error};
    }
    checkThrown(thrown, expected, message);
  },
  async doesNotReject(promise) { await (typeof promise === 'function' ? promise() : promise); }
});
assert.strict = Object.assign((value, message) => assert(value, message), assert, {
  equal: assert.strictEqual,
  notEqual: assert.notStrictEqual,
  deepEqual: assert.deepStrictEqual,
  notDeepEqual: assert.notDeepStrictEqual
});
assert.strict.strict = assert.strict;
module.exports = assert;
