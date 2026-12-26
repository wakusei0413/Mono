import { ScrollView, StyleSheet, Text, View } from 'react-native';
import { GestureDetector } from 'react-native-gesture-handler';
import { call, current, native, useCore, type Exclusive, type Loudness, type Quality, type Settings, type Signal, type Sound } from './core';
import { dots } from './Items';
import { useOwnTouch } from './motion';
import { nav } from './nav';
import { Faders } from './controls';
import { ask, choose, confirm, Sheet, SheetScroll, useSheetGestures } from './Sheet';
import { t } from './text';
import { useTheme } from './theme';
import { Connected, Fact, IconButton, MenuRow, Segment, Segments, TextButton, Toggle, Value } from './widgets';

const QUALITIES = { STANDARD: 'quality_standard', HIGHER: 'quality_higher', LOSSLESS: 'quality_lossless', HI_RES: 'quality_hires' } as const;
const LOUDNESS = { OFF: 'off', TRACK: 'loudness_track', ALBUM: 'loudness_album' } as const;
const SPEEDS = [0.5, 0.75, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
const CROSSFADES = [0, 2, 4, 6, 8, 12];
const OFFSET_STEP = 100;

export const qualityName = (quality?: Quality | null) => (quality ? t(QUALITIES[quality]) : '');
export const speedLabel = (speed: number) => `${Number(speed.toFixed(2))}×`;
export const crossfadeLabel = (ms: number) => (ms === 0 ? t('off') : t('seconds', ms / 1000));
export const loudnessLabel = (loudness: Loudness) => t(LOUDNESS[loudness]);
let presets: ReturnType<typeof native.eqPresets> | undefined;
const eqPresets = () => (presets ??= native.eqPresets());
export const equalizerLabel = (sound: Sound) =>
  sound.eqOn ? eqPresets().find(({ id }) => id === sound.eqPreset)?.name ?? t('eq_custom') : t('off');
export const isSleeping = (settings?: Settings | null) => !!settings && (settings.sleepMinutes !== null || settings.sleepAfterTrack);
export const sleepLabel = ({ sleepAfterTrack, sleepMinutes }: Settings) =>
  sleepAfterTrack ? t('sleep_after_track') : sleepMinutes !== null ? t('minutes', sleepMinutes) : t('off');

/** What the switch cannot tell: whether the DAC really plays alone. */
export function exclusiveDetail(state: Exclusive) {
  switch (state.type) {
    case 'Off': return t('exclusive_hint');
    case 'Opening': return t('exclusive_opening');
    case 'NoDac': return t('exclusive_no_dac');
    case 'OldSystem': return t('exclusive_old_system');
    case 'Unsupported': return t('exclusive_unsupported');
    case 'Active': return t(state.bitPerfect ? 'exclusive_bit_perfect' : 'exclusive_active', Number((state.sampleRate / 1000).toFixed(1)), state.bits);
  }
}

export const setExclusive = (on: boolean) => {
  if (!on) call('setExclusive', false);
  else confirm({ title: t('exclusive_title'), detail: t('exclusive_warning'), action: t('turn_on'), run: () => call('setExclusive', true) });
};

export function chooseQuality() {
  const settings = current('settings');
  if (!settings) return;
  const { quality, trackQualities } = settings;
  choose(t('quality'), (Object.keys(QUALITIES) as Quality[]).map((key) => ({
    key, label: qualityName(key), detail: trackQualities.length && !trackQualities.includes(key) ? t('quality_missing') : undefined,
  })), quality, (key) => call('setQuality', key));
}

export const chooseSpeed = () => choose(
  t('speed'), SPEEDS.map((key) => ({ key, label: speedLabel(key) })),
  SPEEDS.find((speed) => Math.abs(speed - (current('settings')?.sound.speed ?? 1)) < 0.01), (key) => call('setSpeed', key),
);

export const chooseCrossfade = () => choose(
  t('crossfade'), CROSSFADES.map((seconds) => ({ key: seconds * 1000, label: crossfadeLabel(seconds * 1000) })),
  current('settings')?.sound.crossfadeMs, (key) => call('setCrossfadeMs', key),
);

export const chooseLoudness = () => choose(
  t('loudness'), (Object.keys(LOUDNESS) as Loudness[]).map((key) => ({ key, label: loudnessLabel(key) })),
  current('settings')?.sound.loudness, (key) => call('setLoudness', key),
);

export function chooseSleep() {
  const settings = current('settings');
  const sleeping = isSleeping(settings);
  choose<number | 'track'>(
    t('sleep_timer'),
    [{ key: 0, label: t('off') }, ...[15, 30, 45, 60, 90].map((key) => ({ key, label: t('minutes', key) })), { key: 'track', label: t('sleep_after_track') }],
    settings?.sleepAfterTrack ? 'track' : sleeping ? undefined : 0,
    (key) => {
      if (key === 'track') call('sleepAfterTrack');
      else if (key || sleeping) call('setSleepMinutes', key);
    },
  );
}

/** What one changes while listening; the rest is in the settings. */
export const showSound = () => nav.present((closed) => <Listening closed={closed} />);

function Listening({ closed }: { closed: () => void }) {
  const settings = useCore('settings');
  return settings ? (
    <Sheet title={t('sound')} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Value title={t('quality')} value={qualityName(settings.quality)} onPress={chooseQuality} />
          <Value title={t('equalizer')} value={equalizerLabel(settings.sound)} onPress={showEqualizer} />
          <Value title={t('speed')} value={speedLabel(settings.sound.speed)} onPress={chooseSpeed} />
          <Value title={t('signal_path')} value={signalLabel(settings.sound)} onPress={showSignal} />
        </Segments>
      </SheetScroll>
    </Sheet>
  ) : null;
}

export const showLyricOptions = () => nav.present((closed) => <LyricOptions closed={closed} />);

function LyricOptions({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const settings = useCore('settings');
  const offset = useCore('lyricOffset') ?? 0;
  const seconds = (Math.abs(offset) / 1000).toFixed(1);
  return (
    <Sheet title={t('lyrics_options')} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Toggle title={t('translation')} on={settings?.showTranslation ?? true} onChange={() => call('toggleTranslation')} />
          <Toggle title={t('romaji')} on={settings?.showRomaji ?? false} onChange={() => call('toggleRomaji')} />
        </Segments>
        <Segments>
          <Segment>
            <View style={{ flex: 1 }}>
              <Text style={{ color: theme.foreground, fontSize: 16 }}>{t('lyrics_timing')}</Text>
              <Text style={{ color: theme.muted, fontSize: 13 }}>{offset > 0 ? t('lyrics_earlier', seconds) : offset < 0 ? t('lyrics_later', seconds) : t('lyrics_on_time')}</Text>
            </View>
            {offset !== 0 && <TextButton text={t('reset')} onPress={() => call('adjustLyricOffset', -offset)} />}
            <IconButton name="minus" label={t('lyrics_delay')} onPress={() => call('adjustLyricOffset', -OFFSET_STEP)} />
            <IconButton name="plus" label={t('lyrics_advance')} onPress={() => call('adjustLyricOffset', OFFSET_STEP)} style={{ marginRight: -12 }} />
          </Segment>
        </Segments>
      </SheetScroll>
    </Sheet>
  );
}

/** The desktop's ten bands: presets above, one fader for each band below. */
export const showEqualizer = () => nav.present((closed) => <Equalizer closed={closed} />);

function Equalizer({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const sound = useCore('settings')?.sound;
  const presets = eqPresets();
  if (!sound) return null;
  return (
    <Sheet title={t('equalizer')} onClosed={closed}>
      <SheetScroll gap={12}>
        <Segments><Toggle title={t('equalizer')} on={sound.eqOn} onChange={(on) => call('setEqEnabled', on)} /></Segments>
        <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={{ paddingHorizontal: 16 }}>
          <Connected choices={presets.map(({ id, name }) => ({ key: id, label: name }))} selected={sound.eqOn ? sound.eqPreset ?? '' : ''} onSelect={(id) => call('applyEqPreset', id)} />
        </ScrollView>
        <View style={{ marginHorizontal: 12, opacity: sound.eqOn ? 1 : 0.5 }}><Bands bands={sound.eqBands} /></View>
        <Segments>
          <View style={{ backgroundColor: theme.surface, paddingHorizontal: 20, paddingVertical: 10 }}>
            <View style={{ flexDirection: 'row' }}>
              <Text style={{ flex: 1, color: theme.foreground, fontSize: 16 }}>{t('eq_preamp')}</Text>
              <Text style={{ color: theme.muted, fontSize: 14 }}>{`${decibels(sound.eqPreampDb)} dB`}</Text>
            </View>
            <Text style={{ color: theme.muted, fontSize: 13 }}>{t('eq_preamp_hint')}</Text>
            <Faders
              style={{ height: 44 }} dark={theme.dark} values={[sound.eqPreampDb]} labels={[t('eq_preamp')]}
              onGain={({ nativeEvent: { db } }) => call('setEqPreamp', db)}
            />
          </View>
        </Segments>
        <Segments>
          <Toggle title={t('eq_per_device')} detail={t('eq_per_device_hint', sound.device ?? '–')} on={sound.eqPerDevice} onChange={(on) => call('setEqPerDevice', on)} />
          <MenuRow
            icon="folder_plus" text={t('import_eq')}
            onPress={() => ask({ title: t('import_eq'), label: t('import_eq_hint'), action: t('import_action'), lines: 8, run: (text) => call('importEq', text) })}
          />
        </Segments>
      </SheetScroll>
    </Sheet>
  );
}

const kilohertz = (hz: number) => `${Number((hz / 1000).toFixed(1))} kHz`;

/** "FLAC · 44.1 kHz / 16 bit · 900 kbps", as far as it is known. */
export const format = ({ format, sampleRate, bits, bitrateKbps, channels }: Pick<Signal, 'format' | 'sampleRate' | 'bits' | 'bitrateKbps' | 'channels'>) => dots(
  format?.toUpperCase(), sampleRate && kilohertz(sampleRate) + (bits ? ` / ${bits} bit` : ''), bitrateKbps && `${bitrateKbps} kbps`, channels && t('channels', channels),
);

export const signalLabel = ({ signal }: Sound) => (signal.bitPerfect ? t('bit_perfect') : signal.sampleRate ? kilohertz(signal.sampleRate) : '');

export const showSignal = () => nav.present((closed) => <SignalPath closed={closed} />);

/** From the file to the output, and what changes the sound on the way. */
function SignalPath({ closed }: { closed: () => void }) {
  const sound = useCore('settings')?.sound;
  if (!sound) return null;
  const { signal } = sound;
  const changes = dots(
    signal.gainDb !== null && `${t('loudness')} ${decibels(signal.gainDb)} dB`, sound.eqOn && `${t('equalizer')} ${equalizerLabel(sound)}`,
    sound.speed !== 1 && speedLabel(sound.speed), sound.crossfadeMs > 0 && `${t('crossfade')} ${crossfadeLabel(sound.crossfadeMs)}`, signal.resampled && t('resampled'),
  );
  return (
    <Sheet title={t('signal_path')} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Fact title={t('source_file')} text={format(signal) || '–'} />
          <Fact title={t('processing')} text={changes || t('direct')} />
          <Fact title={t('output')} text={dots(sound.device, signal.outputRate && kilohertz(signal.outputRate), signal.outputFormat, signal.bitPerfect && t('bit_perfect')) || '–'} />
        </Segments>
        {signal.takeover && (
          <Segments>
            <Fact title={t('local_file')} text={signal.takeover.replace('/storage/emulated/0/', '')} />
            <MenuRow icon="radio" text={t('play_online')} onPress={() => call('playOnline')} />
          </Segments>
        )}
      </SheetScroll>
    </Sheet>
  );
}

export const decibels = (db: number) => (Math.abs(db) < 0.05 ? '0' : `${db > 0 ? '+' : ''}${Number(db.toFixed(1))}`);
const frequency = (hz: number) => (hz >= 1000 ? `${Math.round(hz / 1000)}k` : `${Math.round(hz)}`);

/** The ten bands side by side. Tap twice for zero. */
function Bands({ bands }: { bands: Sound['eqBands'] }) {
  const theme = useTheme();
  const own = useOwnTouch(useSheetGestures());
  const row = (text: (at: number) => string, color: string) => (
    <View style={{ flexDirection: 'row' }}>
      {bands.map((_, at) => <Text key={at} numberOfLines={1} style={{ flex: 1, textAlign: 'center', color, fontSize: 11 }}>{text(at)}</Text>)}
    </View>
  );
  return (
    <>
      {row((at) => decibels(bands[at].gainDb), theme.foreground)}
      <GestureDetector gesture={own}>
        <View style={{ height: 190 }}>
          <Faders
            vertical style={StyleSheet.absoluteFill} dark={theme.dark} values={bands.map(({ gainDb }) => gainDb)} labels={bands.map(({ freqHz }) => `${frequency(freqHz)} Hz`)}
            onGain={({ nativeEvent: { at, db } }) => call('setEqBand', at, db)}
          />
        </View>
      </GestureDetector>
      {row((at) => frequency(bands[at].freqHz), theme.muted)}
    </>
  );
}
