import { useMemo } from 'react';
import { StyleSheet, View } from 'react-native';
import { Connected } from '../../components/Primitives';
import { t } from '../../i18n';
import { Lyrics } from '../../native/parts';
import { useCoreStore } from '../../store/coreStore';
import { ThemeProvider } from '../../theme';
import { CommentsPane } from './CommentsPane';
import { QueueList } from './QueueSheet';

export type Shown = 'lyrics' | 'queue' | 'comments';

/** What stands beside the cover on a screen that lies: the lyrics, the queue or the comments. */
export function SidePane({
  shown,
  onShow,
  local,
  active,
  bottom,
  keyboardOpen,
  keyboardInset,
}: {
  /** `null` until the user chose one. */
  shown: Shown | null;
  onShow: (shown: Shown) => void;
  /** Nobody comments on files. */
  local: boolean;
  active: boolean;
  bottom: number;
  keyboardOpen: boolean;
  keyboardInset: number;
}) {
  // An app from before its core handed them over knows of none.
  const mute = useCoreStore((s) => s.hasLyrics === false || s.lyrics === undefined);
  const choices = useMemo(
    () => [
      { key: 'lyrics' as Shown, label: t('lyrics') },
      { key: 'queue' as Shown, label: t('queue') },
      ...(local ? [] : [{ key: 'comments' as Shown, label: t('comments') }]),
    ],
    [local],
  );
  const wanted = shown ?? (mute ? 'queue' : 'lyrics');
  const now = local && wanted === 'comments' ? 'queue' : wanted;
  return (
    <ThemeProvider night>
      <View style={styles.pane}>
        <Connected fill style={styles.tabs} choices={choices} selected={now} onSelect={onShow} />
        {now === 'queue' && <QueueList />}
        {now === 'comments' && <CommentsPane bottom={bottom} keyboardOpen={keyboardOpen} keyboardInset={keyboardInset} />}
        {now === 'lyrics' && <Lyrics style={{ flex: 1 }} active={active} />}
      </View>
    </ThemeProvider>
  );
}

const styles = StyleSheet.create({
  pane: { flex: 1, paddingRight: 16, gap: 8 },
  tabs: { marginHorizontal: 24 },
});
