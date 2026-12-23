'use strict';
const unsupported = () => {
  throw new Error('http2 is not supported in Kap plugins');
};
module.exports = {
  connect: unsupported,
  createServer: unsupported,
  createSecureServer: unsupported,
  constants: {
    HTTP2_HEADER_PATH: ':path',
    HTTP2_HEADER_METHOD: ':method',
    HTTP2_HEADER_STATUS: ':status',
    HTTP2_HEADER_AUTHORITY: ':authority',
    HTTP2_HEADER_SCHEME: ':scheme',
    NGHTTP2_CANCEL: 8
  },
  Http2ServerRequest: class {},
  Http2ServerResponse: class {}
};
