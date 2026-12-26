import { useEffect } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { Segments, Value } from '../../components/Primitives';
import { Sheet, SheetScroll } from '../../components/Sheet';
import { t } from '../../i18n';
import { useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { showEqualizer } from './EqualizerSheet';
import { equalizerLabel, qualityName, signalLabel, speedLabel } from './formatters';
import { chooseQuality, chooseSpeed } from './pickers';
import { showSignal } from './SignalPathSheet';

/** What one changes while listening; the rest is in the settings. */
export const showSound = () => nav.present((closed) => <ListeningSheet closed={closed} />);

function ListeningSheet({ closed }: { closed: () => void }) {
  const settings = useCoreStore(
    useShallow((s) => (s.settings ? { quality: s.settings.quality, sound: s.settings.sound } : null)),
  );
  useEffect(() => {
    if (!settings) closed();
  }, [settings, closed]);
  if (!settings) return null;
  return (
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
  );
}
