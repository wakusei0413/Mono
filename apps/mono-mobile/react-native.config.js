// Android's pages are React Native's own; only iOS uses the system's controllers.
module.exports = {
  dependencies: {
    'react-native-screens': { platforms: { android: null } },
  },
};
