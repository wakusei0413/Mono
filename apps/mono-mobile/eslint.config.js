const { defineConfig } = require('eslint/config');
const expoConfig = require('eslint-config-expo/flat');

module.exports = defineConfig([
  expoConfig,
  {
    ignores: [
      'android/**',
      'dist/**',
      '.expo/**',
      '.expo-verify-dist/**',
      'modules/**',
      'plugins/**',
      'scripts/**',
    ],
  },
]);
