import { t } from '../../i18n';
import { readEqPresets } from '../../native/module';
import type { Exclusive, Loudness, Quality, Settings, Sound } from '../../types/core';
import { kilohertz } from '../../utils/format';

export const QUALITIES = {
  STANDARD: 'quality_standard',
  HIGHER: 'quality_higher',
  LOSSLESS: 'quality_lossless',
  HI_RES: 'quality_hires',
} as const;

export const LOUDNESS_LABELS = {
  OFF: 'off',
  TRACK: 'loudness_track',
  ALBUM: 'loudness_album',
} as const;

export const SPEEDS = [0.5, 0.75, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
export const CROSSFADES = [0, 2, 4, 6, 8, 12];

export const qualityName = (quality?: Quality | null) => (quality ? t(QUALITIES[quality]) : '');
export const speedLabel = (speed: number) => `${Number(speed.toFixed(2))}×`;
export const crossfadeLabel = (ms: number) => (ms === 0 ? t('off') : t('seconds', ms / 1000));
export const loudnessLabel = (loudness: Loudness) => t(LOUDNESS_LABELS[loudness]);

let cachedPresets: ReturnType<typeof readEqPresets> | undefined;
export const eqPresets = () => (cachedPresets ??= readEqPresets());

export const equalizerLabel = (sound: Sound) =>
  sound.eqOn ? eqPresets().find(({ id }) => id === sound.eqPreset)?.name ?? t('eq_custom') : t('off');

export const isSleeping = (settings?: Settings | null) =>
  !!settings && (settings.sleepMinutes !== null || settings.sleepAfterTrack);

export const sleepLabel = ({ sleepAfterTrack, sleepMinutes }: Settings) =>
  sleepAfterTrack ? t('sleep_after_track') : sleepMinutes !== null ? t('minutes', sleepMinutes) : t('off');

export const signalLabel = ({ signal }: Sound) =>
  signal.bitPerfect ? t('bit_perfect') : signal.sampleRate ? kilohertz(signal.sampleRate) : '';

/** What the switch cannot tell: whether the DAC really plays alone. */
export function exclusiveDetail(state: Exclusive): string {
  switch (state.type) {
    case 'Off':
      return t('exclusive_hint');
    case 'Opening':
      return t('exclusive_opening');
    case 'NoDac':
      return t('exclusive_no_dac');
    case 'OldSystem':
      return t('exclusive_old_system');
    case 'Unsupported':
      return t('exclusive_unsupported');
    case 'Active':
      return t(
        state.bitPerfect ? 'exclusive_bit_perfect' : 'exclusive_active',
        Number((state.sampleRate / 1000).toFixed(1)),
        state.bits,
      );
  }
}
