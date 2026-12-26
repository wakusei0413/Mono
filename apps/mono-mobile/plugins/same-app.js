const { withAndroidManifest, withAppBuildGradle } = require('expo/config-plugins');

/**
 * Keeps the id and key of the first Mono for Android, so that it installs over that and keeps
 * the sign-in. The code has its own namespace, as `com.mono.mobile` is the native module.
 */
module.exports = (config) => {
  config = withAndroidManifest(config, (manifest) => {
    const app = manifest.modResults.manifest.application[0].$;
    app['android:icon'] = '@mipmap/mono_launcher';
    delete app['android:roundIcon'];
    return manifest;
  });
  return withAppBuildGradle(config, (gradle) => {
    gradle.modResults.contents = gradle.modResults.contents
      .replace(/applicationId '[^']*'/, "applicationId 'com.mono.mobile'")
      .replace(/versionCode \d+/, 'versionCode 2')
      .replace(/storeFile file\('debug\.keystore'\)/, "storeFile new File(System.getProperty('user.home'), '.android/debug.keystore')");
    return gradle;
  });
};
