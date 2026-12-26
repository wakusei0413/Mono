// Settings of the interface alone. What `app.json` says is compiled into the app and counts as its native half
// (`scripts/runtime.mjs`), so changing it makes phones fetch the whole APK. Nothing native may be set here.
module.exports = ({ config }) => ({
  ...config,
  experiments: { ...config.experiments, reactCompiler: true },
});
