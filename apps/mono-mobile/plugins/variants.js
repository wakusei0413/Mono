const { withAppBuildGradle } = require('expo/config-plugins');

const SUFFIX = "applicationIdSuffix '.dev'";

/**
 * Two apps side by side: the release build is Mono (`com.mono.mobile`), the development builds
 * are Mono Dev (`com.mono.mobile.dev`) with a name, an icon and data of their own.
 * React Native's `debugOptimized` copies what is set for `debug`, but not its sources.
 */
const variants = (gradle) =>
  gradle.includes(SUFFIX)
    ? gradle
    : gradle
        .replace(/(buildTypes \{\s*debug \{\n)/, `$1            ${SUFFIX}\n`)
        .replace(
          /\n    buildTypes \{/,
          `
    sourceSets {
        ['debug', 'debugOptimized'].each { maybeCreate(it).res.srcDir '../../plugins/dev/res' }
        maybeCreate('release').manifest.srcFile '../../plugins/stable/AndroidManifest.xml'
    }
    buildTypes {`,
        );

module.exports = (config) =>
  withAppBuildGradle(config, (gradle) => {
    gradle.modResults.contents = variants(gradle.modResults.contents);
    return gradle;
  });
module.exports.variants = variants;
