'use strict';
// What Node's lib/path.js needs from Node's internals.
const fail = (name, type, value) => {
  const received = value === null ? 'null' : typeof value;
  const error = new TypeError(`The "${name}" argument must be of type ${type}. Received ${received}`);
  throw Object.assign(error, {code: 'ERR_INVALID_ARG_TYPE'});
};

module.exports = {
  CHAR_UPPERCASE_A: 65,
  CHAR_LOWERCASE_A: 97,
  CHAR_UPPERCASE_Z: 90,
  CHAR_LOWERCASE_Z: 122,
  CHAR_DOT: 46,
  CHAR_FORWARD_SLASH: 47,
  CHAR_BACKWARD_SLASH: 92,
  CHAR_COLON: 58,
  CHAR_QUESTION_MARK: 63,
  validateString: (value, name) => { if (typeof value !== 'string') fail(name, 'string', value); },
  validateObject: (value, name) => { if (value === null || typeof value !== 'object') fail(name, 'object', value); },
  getLazy: create => create,
  emitExperimentalWarning() {}
};
