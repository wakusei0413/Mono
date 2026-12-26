import { Text, View } from 'react-native';
import { useShallow } from 'zustand/react/shallow';
import { IconButton, Segment, Segments, TextButton, Toggle } from '../../components/Primitives';
import { Sheet, SheetScroll } from '../../components/Sheet';
import { t } from '../../i18n';
import { core, currentCore, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';

const OFFSET_STEP = 100;

export const showLyricOptions = () => nav.present((closed) => <LyricOptionsSheet closed={closed} />);

function LyricOptionsSheet({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const prefs = useCoreStore(
    useShallow((s) => ({
      showTranslation: s.settings?.showTranslation ?? true,
      showRomaji: s.settings?.showRomaji ?? false,
      offset: s.lyricOffset ?? 0,
    })),
  );
  const seconds = (Math.abs(prefs.offset) / 1000).toFixed(1);
  return (
    <Sheet title={t('lyrics_options')} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Toggle title={t('translation')} on={prefs.showTranslation} onChange={() => core.toggleTranslation()} />
          <Toggle title={t('romaji')} on={prefs.showRomaji} onChange={() => core.toggleRomaji()} />
        </Segments>
        <Segments>
          <Segment>
            <View style={{ flex: 1 }}>
              <Text style={{ color: theme.foreground, fontSize: 16 }}>{t('lyrics_timing')}</Text>
              <Text style={{ color: theme.muted, fontSize: 13 }}>
                {prefs.offset > 0
                  ? t('lyrics_earlier', seconds)
                  : prefs.offset < 0
                    ? t('lyrics_later', seconds)
                    : t('lyrics_on_time')}
              </Text>
            </View>
            {prefs.offset !== 0 && (
              <TextButton
                text={t('reset')}
                onPress={() => {
                  // Read latest offset so rapid double-taps never invert it.
                  const latest = currentCore('lyricOffset') ?? 0;
                  if (latest !== 0) core.adjustLyricOffset(-latest);
                }}
              />
            )}
            <IconButton name="minus" label={t('lyrics_delay')} onPress={() => core.adjustLyricOffset(-OFFSET_STEP)} />
            <IconButton
              name="plus"
              label={t('lyrics_advance')}
              onPress={() => core.adjustLyricOffset(OFFSET_STEP)}
              style={{ marginRight: -12 }}
            />
          </Segment>
        </Segments>
      </SheetScroll>
    </Sheet>
  );
}
