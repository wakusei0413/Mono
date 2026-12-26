const { networkInterfaces } = require('node:os');

/** The address of this computer in the home network; a proxy's own network (198.18.x) is not one. */
module.exports = Object.values(networkInterfaces()).flat()
  .find(({ family, internal, address }) => family === 'IPv4' && !internal && /^(192\.168|10|172\.(1[6-9]|2\d|3[01]))\./.test(address))?.address ?? '127.0.0.1';
