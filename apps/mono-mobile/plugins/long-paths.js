const { withAppBuildGradle } = require('expo/config-plugins');

const CMAKE = '3.31.6';

/**
 * React Native's libraries have object files with paths over 260 characters. The ninja
 * of the default CMake cannot open those on Windows, that of this one can
 * (`sdkmanager "cmake;3.31.6"`, with long paths enabled in Windows).
 */
module.exports = (config) =>
  withAppBuildGradle(config, (gradle) => {
    if (!gradle.modResults.contents.includes(CMAKE)) {
      gradle.modResults.contents = gradle.modResults.contents.replace(
        /\nandroid \{/,
        `\nandroid {\n    externalNativeBuild { cmake { version "${CMAKE}" } }`,
      );
    }
    return gradle;
  });
