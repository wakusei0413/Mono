/** Where `npm run publish` serves updates. */
const address = require('./scripts/address.js');

module.exports = ({ config }) => ({
  ...config,
  // Raise it with every change to the native half: older apps must not load JavaScript that needs it.
  runtimeVersion: '10',
  updates: {
    url: `http://${address}:8790/manifest`,
    checkAutomatically: 'NEVER',
    // Lets the settings point the app to another address. Only updates signed with our key ever run.
    disableAntiBrickingMeasures: true,
    codeSigningCertificate: './certs/certificate.pem',
    codeSigningMetadata: { keyid: 'main', alg: 'rsa-v1_5-sha256' },
  },
});
