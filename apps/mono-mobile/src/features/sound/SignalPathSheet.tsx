import { useEffect } from 'react';
import { Fact, MenuRow, Segments } from '../../components/Primitives';
import { Sheet, SheetScroll } from '../../components/Sheet';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { decibels, dots, formatSignal, kilohertz, stripStoragePrefix } from '../../utils/format';
import { crossfadeLabel, equalizerLabel, speedLabel } from './formatters';

export const showSignal = () => nav.present((closed) => <SignalPathSheet closed={closed} />);

/** From the file to the output, and what changes the sound on the way. */
function SignalPathSheet({ closed }: { closed: () => void }) {
  const sound = useCoreStore((s) => s.settings?.sound);
  useEffect(() => {
    if (!sound) closed();
  }, [sound, closed]);
  if (!sound) return null;
  const { signal } = sound;
  const changes = dots(
    signal.gainDb !== null && `${t('loudness')} ${decibels(signal.gainDb)} dB`,
    sound.eqOn && `${t('equalizer')} ${equalizerLabel(sound)}`,
    sound.speed !== 1 && speedLabel(sound.speed),
    sound.crossfadeMs > 0 && `${t('crossfade')} ${crossfadeLabel(sound.crossfadeMs)}`,
    signal.resampled && t('resampled'),
  );
  const channels = (count: number) => t('channels', count);
  return (
    <Sheet title={t('signal_path')} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Fact title={t('source_file')} text={formatSignal(signal, channels) || '–'} />
          <Fact title={t('processing')} text={changes || t('direct')} />
          <Fact
            title={t('output')}
            text={
              dots(
                sound.device,
                signal.outputRate && kilohertz(signal.outputRate),
                signal.outputFormat,
                signal.bitPerfect && t('bit_perfect'),
              ) || '–'
            }
          />
        </Segments>
        {signal.takeover && (
          <Segments>
            <Fact title={t('local_file')} text={stripStoragePrefix(signal.takeover)} />
            <MenuRow icon="radio" text={t('play_online')} onPress={() => core.playOnline()} />
          </Segments>
        )}
      </SheetScroll>
    </Sheet>
  );
}
