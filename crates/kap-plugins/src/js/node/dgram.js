'use strict';
module.exports = {
  createSocket() { throw new Error('Raw network sockets are not supported in Kap plugins'); }
};
