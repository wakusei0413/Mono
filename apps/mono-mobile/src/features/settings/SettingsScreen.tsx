import { reloadAppAsync } from 'expo';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import Animated from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Segments, Spinner, Toggle, Value } from '../../components/Primitives';
import { choose, confirm } from '../../components/Sheet';
import { barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { SwipeBack } from '../../components/SwipeBack';
import { useMargin } from '../../hooks/useWide';
import { pageMotion } from '../../hooks/useOwnTouch';
import { t } from '../../i18n';
import {
  fileSize,
  openSignIn,
  readCacheSize,
  readLanguage,
  setAppearance,
  setLanguage as setNativeLanguage,
  setWallpaperColors,
  version,
} from '../../native/module';
import { core, useCoreStore } from '../../store/coreStore';
import { Level, useBack } from '../../store/backManager';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Appearance, LanguageKey } from '../../types/core';
import { cacheLabel, dots } from '../../utils/format';
import { showAccounts } from '../accounts';
import {
  chooseCrossfade,
  chooseLoudness,
  chooseQuality,
  chooseSleep,
  chooseSpeed,
  crossfadeLabel,
  equalizerLabel,
  exclusiveDetail,
  loudnessLabel,
  qualityName,
  setExclusive,
  showEqualizer,
  showSignal,
  signalLabel,
  sleepLabel,
  speedLabel,
} from '../sound';
import { Group } from './Group';
import { UpdateSettings } from './updates';

const APPEARANCES: { key: Appearance; label: string }[] = [
  { key: 'System', label: t('appearance_system') },
  { key: 'Light', label: t('appearance_light') },
  { key: 'Dark', label: t('appearance_dark') },
];

const LANGUAGES: { key: LanguageKey; label: string }[] = [
  { key: 'auto', label: t('language_auto') },
  { key: 'zh-CN', label: '简体中文' },
  { key: 'en', label: 'English' },
];

const CACHES = [0, 512, 1024, 2048, 5120];

/** The interface starts again in the other language; the music goes on. */
const applyLanguage = (key: LanguageKey) => {
  if (key === readLanguage().chosen) return;
  setNativeLanguage(key);
  void reloadAppAsync();
};

export function SettingsScreen() {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const { width } = useWindowDimensions();
  const motion = useMemo(() => pageMotion(width), [width]);
  const settings = useCoreStore((s) => s.settings);
  const accounts = useCoreStore((s) => s.accounts) ?? [];
  const plugins = useCoreStore((s) => s.plugins);
  const look = useCoreStore((s) => s.look);
  const [cache, setCache] = useState('');
  const { y, Scroll } = useCollapse('page');
  const margin = useMargin();
  const mountedRef = useRef(true);

  const measure = useCallback(() => {
    readCacheSize()
      .then((bytes) => {
        if (mountedRef.current) setCache(fileSize(bytes));
      })
      .catch((err) => {
        console.warn('readCacheSize failed', err);
      });
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    measure();
    return () => {
      mountedRef.current = false;
    };
  }, [measure]);

  const close = useCallback(() => nav.settings(false), []);
  useBack(Level.Settings, true, close);

  const chosenLang = readLanguage().chosen;
  const offLabel = t('off');

  return (
    <Animated.View {...motion} style={StyleSheet.absoluteFill}>
      <SwipeBack onBack={close}>
        <View style={{ flex: 1, backgroundColor: theme.sheet }}>
          {!settings ? (
            <View style={{ flex: 1, justifyContent: 'center', alignItems: 'center' }}>
              <Spinner />
            </View>
          ) : (
            <Scroll contentContainerStyle={{ paddingHorizontal: margin, paddingBottom: insets.bottom + 20 }}>
              <LargeTitle back />
              <Group title={t('display')} />
              <Segments>
                <Value
                  title={t('appearance')}
                  value={APPEARANCES.find(({ key }) => key === look.appearance)?.label ?? ''}
                  onPress={() => choose(t('appearance'), APPEARANCES, look.appearance, setAppearance)}
                />
                {look.wallpaperSupported && (
                  <Toggle
                    title={t('wallpaper_colors')}
                    detail={t('wallpaper_colors_hint')}
                    on={look.wallpaper}
                    onChange={setWallpaperColors}
                  />
                )}
                {settings.motion !== undefined && (
                  <Toggle title={t('motion')} detail={t('motion_hint')} on={settings.motion} onChange={(on) => core.setMotion(on)} />
                )}
                {settings.visualEffects !== undefined && (
                  <Toggle
                    title={t('visual_effects')}
                    detail={t('visual_effects_hint')}
                    on={settings.visualEffects}
                    onChange={(on) => core.setVisualEffects(on)}
                  />
                )}
                <Value
                  title={t('language')}
                  value={LANGUAGES.find(({ key }) => key === chosenLang)?.label ?? ''}
                  onPress={() => choose(t('language'), LANGUAGES, chosenLang, applyLanguage)}
                />
              </Segments>
              <Group title={t('playback')} />
              <Segments>
                <Value title={t('quality')} value={qualityName(settings.quality)} onPress={chooseQuality} />
                <Toggle title={t('autoplay')} detail={t('autoplay_hint')} on={settings.autoplay} onChange={(on) => core.setAutoplay(on)} />
                <Toggle title={t('prefer_local')} detail={t('prefer_local_hint')} on={settings.preferLocal} onChange={(on) => core.setPreferLocal(on)} />
                <Value title={t('sleep_timer')} value={sleepLabel(settings)} onPress={chooseSleep} />
              </Segments>
              <Group title={t('sound')} />
              <Segments>
                <Value title={t('equalizer')} value={equalizerLabel(settings.sound)} onPress={showEqualizer} />
                <Value title={t('speed')} value={speedLabel(settings.sound.speed)} onPress={chooseSpeed} />
                <Value title={t('crossfade')} value={crossfadeLabel(settings.sound.crossfadeMs)} onPress={chooseCrossfade} />
                <Value title={t('loudness')} value={loudnessLabel(settings.sound.loudness)} onPress={chooseLoudness} />
                <Toggle
                  title={t('exclusive')}
                  detail={exclusiveDetail(settings.sound.exclusive)}
                  on={settings.sound.exclusive.type !== 'Off'}
                  onChange={setExclusive}
                />
                <Value title={t('signal_path')} value={signalLabel(settings.sound)} onPress={showSignal} />
              </Segments>
              <Group title={t('lyrics')} />
              <Segments>
                <Toggle title={t('translation')} on={settings.showTranslation} onChange={() => core.toggleTranslation()} />
                <Toggle title={t('romaji')} on={settings.showRomaji} onChange={() => core.toggleRomaji()} />
              </Segments>
              <Group title={t('storage')} />
              <Segments>
                <Value
                  title={t('cache_limit')}
                  value={cacheLabel(settings.cacheLimitMb, offLabel)}
                  onPress={() =>
                    choose(
                      t('cache_limit'),
                      CACHES.map((key) => ({ key, label: cacheLabel(key, offLabel) })),
                      settings.cacheLimitMb,
                      (mb) => core.setCacheLimitMb(mb),
                    )
                  }
                />
                <Value
                  title={t('clear_cache')}
                  value={cache}
                  onPress={() =>
                    confirm({
                      title: t('clear_cache'),
                      detail: t('clear_cache_detail', cache),
                      action: t('clear'),
                      run: () => {
                        core.clearCache();
                        measure();
                      },
                    })
                  }
                />
              </Segments>
              <Group title={t('plugins')} />
              <Segments>
                <Value
                  title={t('plugins_manage')}
                  value={plugins ? t('plugins_on', plugins.plugins.filter(({ enabled }) => enabled).length) : ''}
                  onPress={() => nav.plugins(true)}
                />
              </Segments>
              {accounts.length > 0 && <Group title={t('account')} />}
              <Segments>
                {accounts.map((account) => {
                  const user = account.expired ? null : account.user;
                  const saved = account.profiles.length;
                  return (
                    <Value
                      key={account.provider}
                      title={dots(account.name, user?.nickname)}
                      value={!user ? t('sign_in') : saved > 1 ? t('account_count', saved) : t('manage')}
                      onPress={() => (saved ? showAccounts(account.provider) : openSignIn(account.provider))}
                    />
                  );
                })}
              </Segments>
              <UpdateSettings />
              <Group title={t('about')} />
              <Segments>
                <Value title="Mono" value={version()} />
              </Segments>
            </Scroll>
          )}
          <View pointerEvents="box-none" style={barStyle}>
            <TopBar large margin={margin} y={y} title={t('settings')} onBack={close} />
          </View>
        </View>
      </SwipeBack>
    </Animated.View>
  );
}
