import { useEffect, useMemo } from 'react';
import { ScrollView, StyleSheet, Text, View } from 'react-native';
import { GestureDetector } from 'react-native-gesture-handler';
import { Connected, Faders, MenuRow, Segments, Toggle } from '../../components/Primitives';
import { ask, Sheet, SheetScroll, useSheetGestures } from '../../components/Sheet';
import { useOwnTouch } from '../../hooks/useOwnTouch';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Sound } from '../../types/core';
import { decibels, frequency } from '../../utils/format';
import { eqPresets } from './formatters';

/** The desktop's ten bands: presets above, one fader for each band below. */
export const showEqualizer = () => nav.present((closed) => <EqualizerSheet closed={closed} />);

function EqualizerSheet({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const sound = useCoreStore((s) => s.settings?.sound);
  const presets = eqPresets();
  const presetChoices = useMemo(() => presets.map(({ id, name }) => ({ key: id, label: name })), [presets]);
  useEffect(() => {
    if (!sound) closed();
  }, [sound, closed]);
  if (!sound) return null;
  return (
    <Sheet title={t('equalizer')} onClosed={closed}>
      <EqualizerContent theme={theme} sound={sound} presetChoices={presetChoices} />
    </Sheet>
  );
}

function EqualizerContent({
  theme,
  sound,
  presetChoices,
}: {
  theme: ReturnType<typeof useTheme>;
  sound: Sound;
  presetChoices: { key: string; label: string }[];
}) {
  const sheetGestures = useSheetGestures();
  const preampTouch = useOwnTouch(sheetGestures);
  return (
    <SheetScroll gap={12}>
      <Segments>
        <Toggle title={t('equalizer')} on={sound.eqOn} onChange={(on) => core.setEqEnabled(on)} />
      </Segments>
      <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={{ paddingHorizontal: 16 }}>
        <Connected
          choices={presetChoices}
          selected={sound.eqOn ? sound.eqPreset ?? '' : ''}
          none={t(sound.eqOn ? 'eq_custom' : 'off')}
          onSelect={(id) => core.applyEqPreset(id)}
        />
      </ScrollView>
      <View style={{ marginHorizontal: 12, opacity: sound.eqOn ? 1 : 0.5 }}>
        <Bands bands={sound.eqBands} />
      </View>
      <Segments>
        <View style={{ backgroundColor: theme.surface, paddingHorizontal: 20, paddingVertical: 10 }}>
          <View style={{ flexDirection: 'row' }}>
            <Text style={{ flex: 1, color: theme.foreground, fontSize: 16 }}>{t('eq_preamp')}</Text>
            <Text style={{ color: theme.muted, fontSize: 14 }}>{`${decibels(sound.eqPreampDb)} dB`}</Text>
          </View>
          <Text style={{ color: theme.muted, fontSize: 13 }}>{t('eq_preamp_hint')}</Text>
          <GestureDetector gesture={preampTouch}>
            <View style={{ height: 44 }}>
              <Faders
                style={StyleSheet.absoluteFill}
                dark={theme.dark}
                vertical={false}
                values={[sound.eqPreampDb]}
                labels={[t('eq_preamp')]}
                onGain={({ nativeEvent: { db } }) => core.setEqPreamp(db)}
              />
            </View>
          </GestureDetector>
        </View>
      </Segments>
      <Segments>
        <Toggle
          title={t('eq_per_device')}
          detail={t('eq_per_device_hint', sound.device ?? '–')}
          on={sound.eqPerDevice}
          onChange={(on) => core.setEqPerDevice(on)}
        />
        <MenuRow
          icon="folder_plus"
          text={t('import_eq')}
          onPress={() =>
            ask({
              title: t('import_eq'),
              label: t('import_eq_hint'),
              action: t('import_action'),
              lines: 8,
              run: (text) => core.importEq(text),
            })
          }
        />
      </Segments>
    </SheetScroll>
  );
}

/** The ten bands side by side. Tap twice for zero. */
function Bands({ bands }: { bands: Sound['eqBands'] }) {
  const theme = useTheme();
  const own = useOwnTouch(useSheetGestures());
  const values = useMemo(() => bands.map(({ gainDb }) => gainDb), [bands]);
  const labels = useMemo(() => bands.map(({ freqHz }) => `${frequency(freqHz)} Hz`), [bands]);
  const row = (text: (at: number) => string, color: string) => (
    <View style={{ flexDirection: 'row' }}>
      {bands.map((_, at) => (
        <Text key={at} numberOfLines={1} style={{ flex: 1, textAlign: 'center', color, fontSize: 11 }}>
          {text(at)}
        </Text>
      ))}
    </View>
  );
  return (
    <>
      {row((at) => decibels(bands[at].gainDb), theme.foreground)}
      <GestureDetector gesture={own}>
        <View style={{ height: 190 }}>
          <Faders
            vertical
            style={StyleSheet.absoluteFill}
            dark={theme.dark}
            values={values}
            labels={labels}
            onGain={({ nativeEvent: { at, db } }) => core.setEqBand(at, db)}
          />
        </View>
      </GestureDetector>
      {row((at) => frequency(bands[at].freqHz), theme.muted)}
    </>
  );
}
