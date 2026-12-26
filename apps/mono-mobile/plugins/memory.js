const { withGradleProperties } = require('expo/config-plugins');

/** The template's limit is too small for shrinking the native half as well. */
module.exports = (config) =>
  withGradleProperties(config, (gradle) => {
    const args = gradle.modResults.find(({ key }) => key === 'org.gradle.jvmargs');
    args.value = args.value.replace(/MaxMetaspaceSize=\w+/, 'MaxMetaspaceSize=1g');
    return gradle;
  });
