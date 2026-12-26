const { withAppBuildGradle } = require('expo/config-plugins');

const MARK = 'def monoSigning';

/**
 * What a released app needs: its version from the release workflow (MONO_VERSION and
 * MONO_VERSION_CODE), Mono's own key, and the name of its native half, which decides whether an
 * update can replace the interface alone (scripts/runtime.mjs).
 *
 * The key is ~/.mono/android-keys/signing.properties, or the same names as MONO_KEYSTORE… in the
 * environment. Without one the debug key signs, for builds that are never published.
 */
const release = (gradle) =>
  gradle.includes(MARK)
    ? gradle
    : gradle
        .replace(
          /\nandroid \{\n/,
          `
${MARK} = new Properties()
def monoKeys = new File(System.getProperty('user.home'), '.mono/android-keys/signing.properties')
if (monoKeys.exists()) monoKeys.withInputStream { monoSigning.load(it) }
[storeFile: 'MONO_KEYSTORE', storePassword: 'MONO_KEYSTORE_PASSWORD', keyAlias: 'MONO_KEY_ALIAS', keyPassword: 'MONO_KEYSTORE_PASSWORD'].each { key, name ->
    if (System.getenv(name)) monoSigning[key] = System.getenv(name)
}
def monoRuntime = providers.exec { commandLine 'node', new File(rootDir, '../scripts/runtime.mjs').path }.standardOutput.asText.get().trim()
// For scripts/release.mjs, which has to name the same one.
new File(rootDir, 'app/build').mkdirs()
new File(rootDir, 'app/build/runtime.txt').text = monoRuntime

android {
`,
        )
        .replace(/versionCode \d+/, "versionCode((System.getenv('MONO_VERSION_CODE') ?: '2').toInteger())")
        .replace(/versionName ("[^"]*")/, "versionName(System.getenv('MONO_VERSION') ?: $1)")
        .replace(
          /(signingConfigs \{\n)/,
          `$1        if (monoSigning.storeFile) {
            mono {
                storeFile new File(monoSigning.storeFile)
                storePassword monoSigning.storePassword
                keyAlias monoSigning.keyAlias
                keyPassword monoSigning.keyPassword
            }
        }
`,
        )
        .replace(
          /(\n        release \{\n)([\s\S]*?)signingConfig signingConfigs\.debug/,
          `$1            manifestPlaceholders.monoRuntime = monoRuntime
$2signingConfig signingConfigs.findByName('mono') ?: signingConfigs.debug`,
        );

module.exports = (config) =>
  withAppBuildGradle(config, (gradle) => {
    gradle.modResults.contents = release(gradle.modResults.contents);
    return gradle;
  });
module.exports.release = release;
