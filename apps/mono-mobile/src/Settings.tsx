import { reloadAppAsync } from 'expo';
import { useEffect, useState } from 'react';
import { StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import Animated from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { showAccounts } from './accounts';
import { call, native, useCore, type Appearance, type LanguageKey } from './core';
import { dots } from './Items';
import { pageMotion } from './motion';
import { Level, nav, useBack } from './nav';
import { ask, choose, confirm } from './Sheet';
import {
  chooseCrossfade, chooseLoudness, chooseQuality, chooseSleep, chooseSpeed, crossfadeLabel, equalizerLabel, exclusiveDetail, loudnessLabel, qualityName,
  setExclusive, showEqualizer, showSignal, signalLabel, sleepLabel, speedLabel,
} from './Sound';
import { t } from './text';
import { useTheme } from './theme';
import { barStyle, LargeTitle, TopBar, useCollapse } from './TopBar';
import { setUpdateAddress, useUpdate } from './updates';
import { Segments, Toggle, Value } from './widgets';

const APPEARANCES: { key: Appearance; label: string }[] = [
  { key: 'System', label: t('appearance_system') }, { key: 'Light', label: t('appearance_light') }, { key: 'Dark', label: t('appearance_dark') },
];
const LANGUAGES: { key: LanguageKey; label: string }[] = [{ key: 'auto', label: t('language_auto') }, { key: 'zh-CN', label: '简体中文' }, { key: 'en', label: 'English' }];
/** The interface starts again in the other language; the music goes on. */
const setLanguage = (key: LanguageKey) => {
  if (key === native.language().chosen) return;
  native.setLanguage(key);
  reloadAppAsync();
};
const CACHES = [0, 512, 1024, 2048, 5120];
const cacheLabel = (mb: number) => (mb === 0 ? t('off') : mb < 1024 ? `${mb} MB` : `${mb / 1024} GB`);

export function Settings() {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const motion = pageMotion(useWindowDimensions().width);
  const settings = useCore('settings');
  const accounts = useCore('accounts') ?? [];
  const look = useCore('look')!;
  const update = useUpdate();
  const [cache, setCache] = useState('');
  const { y, Scroll } = useCollapse('page');
  const measure = () => native.cacheSize().then((bytes) => setCache(native.fileSize(bytes)));
  useEffect(() => { measure(); }, []);
  const close = () => nav.settings(false);
  useBack(Level.Settings, true, close);
  if (!settings) return null;
  const { sound } = settings;
  return (
    <Animated.View {...motion} style={[StyleSheet.absoluteFill, { backgroundColor: theme.sheet }]}>
      <Scroll contentContainerStyle={{ paddingBottom: insets.bottom + 20 }}>
        <LargeTitle back />
        <Group title={t('display')} />
        <Segments>
          <Value title={t('appearance')} value={APPEARANCES.find(({ key }) => key === look.appearance)!.label} onPress={() => choose(t('appearance'), APPEARANCES, look.appearance, native.setAppearance)} />
          {look.wallpaperSupported && <Toggle title={t('wallpaper_colors')} detail={t('wallpaper_colors_hint')} on={look.wallpaper} onChange={native.setWallpaperColors} />}
          {settings.motion !== undefined && <Toggle title={t('motion')} detail={t('motion_hint')} on={settings.motion} onChange={(on) => call('setMotion', on)} />}
          {settings.visualEffects !== undefined && <Toggle title={t('visual_effects')} detail={t('visual_effects_hint')} on={settings.visualEffects} onChange={(on) => call('setVisualEffects', on)} />}
          <Value title={t('language')} value={LANGUAGES.find(({ key }) => key === native.language().chosen)?.label ?? ''} onPress={() => choose(t('language'), LANGUAGES, native.language().chosen, setLanguage)} />
        </Segments>
        <Group title={t('playback')} />
        <Segments>
          <Value title={t('quality')} value={qualityName(settings.quality)} onPress={chooseQuality} />
          <Toggle title={t('autoplay')} detail={t('autoplay_hint')} on={settings.autoplay} onChange={(on) => call('setAutoplay', on)} />
          <Toggle title={t('prefer_local')} detail={t('prefer_local_hint')} on={settings.preferLocal} onChange={(on) => call('setPreferLocal', on)} />
          <Value title={t('sleep_timer')} value={sleepLabel(settings)} onPress={chooseSleep} />
        </Segments>
        <Group title={t('sound')} />
        <Segments>
          <Value title={t('equalizer')} value={equalizerLabel(sound)} onPress={showEqualizer} />
          <Value title={t('speed')} value={speedLabel(sound.speed)} onPress={chooseSpeed} />
          <Value title={t('crossfade')} value={crossfadeLabel(sound.crossfadeMs)} onPress={chooseCrossfade} />
          <Value title={t('loudness')} value={loudnessLabel(sound.loudness)} onPress={chooseLoudness} />
          <Toggle title={t('exclusive')} detail={exclusiveDetail(sound.exclusive)} on={sound.exclusive.type !== 'Off'} onChange={setExclusive} />
          <Value title={t('signal_path')} value={signalLabel(sound)} onPress={showSignal} />
        </Segments>
        <Group title={t('lyrics')} />
        <Segments>
          <Toggle title={t('translation')} on={settings.showTranslation} onChange={() => call('toggleTranslation')} />
          <Toggle title={t('romaji')} on={settings.showRomaji} onChange={() => call('toggleRomaji')} />
        </Segments>
        <Group title={t('storage')} />
        <Segments>
          <Value title={t('cache_limit')} value={cacheLabel(settings.cacheLimitMb)} onPress={() => choose(t('cache_limit'), CACHES.map((key) => ({ key, label: cacheLabel(key) })), settings.cacheLimitMb, (mb) => call('setCacheLimitMb', mb))} />
          <Value
            title={t('clear_cache')} value={cache}
            onPress={() => confirm({ title: t('clear_cache'), detail: t('clear_cache_detail', cache), action: t('clear'), run: () => { call('clearCache'); measure(); } })}
          />
        </Segments>
        <Group title={t('account')} />
        <Segments>
          {accounts.map((account) => {
            const user = account.expired ? null : account.user;
            const saved = account.profiles.length;
            return (
              <Value
                key={account.provider} title={dots(account.name, user?.nickname)} value={!user ? t('sign_in') : saved > 1 ? t('account_count', saved) : t('manage')}
                onPress={() => (saved ? showAccounts(account.provider) : native.signIn(account.provider))}
              />
            );
          })}
        </Segments>
        <Group title={t('update')} />
        <Segments>
          <Value title={t('update_check')} value={update.state ?? ''} onPress={update.run} />
          <Value title={t('update_address')} value="" onPress={() => ask({ title: t('update_address'), label: '192.168.1.2:8790', action: t('save'), run: setUpdateAddress })} />
        </Segments>
        <Text style={{ color: theme.muted, fontSize: 13, marginHorizontal: 24, marginTop: 8 }}>{t('update_hint')}</Text>
        <Group title={t('about')} />
        <Segments>
          <Value title="Mono" value={native.version()} />
        </Segments>
      </Scroll>
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large y={y} title={t('settings')} onBack={close} />
      </View>
    </Animated.View>
  );
}

function Group({ title }: { title: string }) {
  const theme = useTheme();
  return <Text style={{ color: theme.muted, fontSize: 13, fontWeight: '600', marginLeft: 24, marginTop: 20, marginBottom: 8 }}>{title}</Text>;
}
