'use strict';
// Libraries only check whether they run inside a domain, which is never the case.
class Domain {}
const create = () => { throw new Error('domain is not supported in Kap plugins'); };
module.exports = {Domain, active: null, create, createDomain: create};
