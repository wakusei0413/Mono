# `scripts/ios-core.sh` puts the Rust core, its Swift API and the app's data into `generated/`;
# it has to run before `pod install`.
Pod::Spec.new do |s|
  s.name = 'MonoNative'
  s.version = '0.1.2'
  s.summary = 'The Rust core of Mono for its React Native interface.'
  s.license = 'MPL-2.0'
  s.author = 'Mono'
  s.homepage = 'https://github.com/wakusei0413/Mono'
  s.source = { git: 'https://github.com/wakusei0413/Mono.git' }
  s.platforms = { ios: '16.4' }
  s.swift_version = '5.9'
  s.static_framework = true

  s.dependency 'ExpoModulesCore'
  s.source_files = '*.swift', 'generated/swift/*.swift'
  s.vendored_frameworks = 'generated/MonoFFI.xcframework'
  s.resource_bundles = { 'MonoAssets' => ['generated/assets/*'] }
  s.frameworks = 'AudioToolbox', 'AVFoundation', 'CoreAudio', 'MediaPlayer', 'Metal', 'QuartzCore', 'Security', 'SystemConfiguration', 'VisionKit'
  s.libraries = 'c++', 'resolv'
  s.pod_target_xcconfig = { 'DEFINES_MODULE' => 'YES' }
end
