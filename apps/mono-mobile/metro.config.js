const { getDefaultConfig } = require('expo/metro-config');
const path = require('path');

const config = getDefaultConfig(__dirname);
// The design tokens are shared with the desktop and the Kotlin app.
config.watchFolders = [...(config.watchFolders ?? []), path.resolve(__dirname, '../../design')];

module.exports = config;
