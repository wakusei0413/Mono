import { Pressable, Text } from 'react-native';
import { Segment, Segments } from '../../components/Primitives';
import { Sheet, SheetScroll, useClose } from '../../components/Sheet';
import { Icon } from '../../components/Icon';
import { usePosition } from '../../hooks/usePosition';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Player } from '../../types/core';
import { time } from '../../utils/format';

/** The part of a long video that plays now; leads to all of them. */
export function ChapterBadge({ player, visible }: { player: Player; visible: boolean }) {
  const chapters = useCoreStore((s) => s.chapters);
  const position = usePosition(player, visible && !!chapters?.length);
  if (!chapters?.length) return null;
  const now = chapters.findLast(({ startMs }) => startMs <= position) ?? chapters[0];
  return (
    <Pressable
      style={{
        position: 'absolute',
        top: -34,
        left: 0,
        maxWidth: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        height: 28,
        borderRadius: 14,
        paddingHorizontal: 11,
        backgroundColor: '#ffffff1f',
      }}
      hitSlop={8}
      accessibilityLabel={t('chapters')}
      onPress={() => nav.present((closed) => <ChaptersSheet player={player} closed={closed} />)}
    >
      <Icon name="list_music" size={14} color="#ffffffcc" />
      <Text numberOfLines={1} style={{ flexShrink: 1, color: '#ffffffcc', fontSize: 13 }}>
        {now.title}
      </Text>
      <Icon name="chevron_right" size={14} color="#ffffff99" />
    </Pressable>
  );
}

function ChaptersSheet({ player, closed }: { player: Player; closed: () => void }) {
  return (
    <Sheet title={t('chapters')} onClosed={closed}>
      <SheetScroll>
        <ChapterList player={player} />
      </SheetScroll>
    </Sheet>
  );
}

function ChapterList({ player }: { player: Player }) {
  const theme = useTheme();
  const close = useClose();
  const chapters = useCoreStore((s) => s.chapters) ?? [];
  const currentPlayer = useCoreStore((s) => s.player) ?? player;
  const position = usePosition(currentPlayer, true);
  const now = chapters.findLastIndex(({ startMs }) => startMs <= position);
  return (
    <Segments>
      {chapters.map(({ startMs, title }, at) => (
        <Segment
          key={`${at}:${startMs}`}
          tint={at === now ? `${theme.accent}1f` : undefined}
          onPress={() => {
            core.seek(startMs);
            close();
          }}
        >
          <Text style={{ flex: 1, color: at === now ? theme.accent : theme.foreground, fontSize: 15.5 }}>{title}</Text>
          <Text style={{ color: theme.muted, fontSize: 13, marginLeft: 12 }}>{time(startMs)}</Text>
        </Segment>
      ))}
    </Segments>
  );
}
