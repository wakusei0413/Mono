import { choose, confirm } from '../../components/Sheet';
import { t } from '../../i18n';
import { core, currentCore } from '../../store/coreStore';
import type { Loudness, Quality } from '../../types/core';
import {
  CROSSFADES,
  crossfadeLabel,
  isSleeping,
  LOUDNESS_LABELS,
  loudnessLabel,
  QUALITIES,
  qualityName,
  SPEEDS,
  speedLabel,
} from './formatters';

export const setExclusive = (on: boolean) => {
  if (!on) core.setExclusive(false);
  else {
    confirm({
      title: t('exclusive_title'),
      detail: t('exclusive_warning'),
      action: t('turn_on'),
      run: () => core.setExclusive(true),
    });
  }
};

export function chooseQuality() {
  const settings = currentCore('settings');
  if (!settings) return;
  const { quality, trackQualities } = settings;
  choose(
    t('quality'),
    (Object.keys(QUALITIES) as Quality[]).map((key) => ({
      key,
      label: qualityName(key),
      detail: trackQualities.length && !trackQualities.includes(key) ? t('quality_missing') : undefined,
    })),
    quality,
    (key) => core.setQuality(key),
  );
}

export const chooseSpeed = () =>
  choose(
    t('speed'),
    SPEEDS.map((key) => ({ key, label: speedLabel(key) })),
    SPEEDS.find((speed) => Math.abs(speed - (currentCore('settings')?.sound.speed ?? 1)) < 0.01),
    (key) => core.setSpeed(key),
  );

export const chooseCrossfade = () =>
  choose(
    t('crossfade'),
    CROSSFADES.map((seconds) => ({ key: seconds * 1000, label: crossfadeLabel(seconds * 1000) })),
    currentCore('settings')?.sound.crossfadeMs,
    (key) => core.setCrossfadeMs(key),
  );

export const chooseLoudness = () =>
  choose(
    t('loudness'),
    (Object.keys(LOUDNESS_LABELS) as Loudness[]).map((key) => ({ key, label: loudnessLabel(key) })),
    currentCore('settings')?.sound.loudness,
    (key) => core.setLoudness(key),
  );

export function chooseSleep() {
  const settings = currentCore('settings');
  const sleeping = isSleeping(settings);
  choose<number | 'track'>(
    t('sleep_timer'),
    [
      { key: 0, label: t('off') },
      ...[15, 30, 45, 60, 90].map((key) => ({ key, label: t('minutes', key) })),
      { key: 'track', label: t('sleep_after_track') },
    ],
    settings?.sleepAfterTrack ? 'track' : sleeping ? undefined : 0,
    (key) => {
      if (key === 'track') core.sleepAfterTrack();
      else if (key || sleeping) core.setSleepMinutes(key);
    },
  );
}
