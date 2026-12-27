import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useMemo } from 'react';
import { Text, View, type ScrollViewProps } from 'react-native';
import { CardRow, CoverPair } from '../../components/Cards';
import { brandIcon, Hint, Icon, Loading, Spinner, TextButton, Verify } from '../../components/Primitives';
import { TrackRow } from '../../components/TrackRow';
import { useAbreast } from '../../hooks/useWide';
import { formatUserError, t } from '../../i18n';
import { core } from '../../store/coreStore';
import { useTheme } from '../../theme';
import type { Card, SearchSection, SearchState, Track } from '../../types/core';
import { paired, type Pair } from '../../utils/list';
import { showTrackMenu } from '../tracks';

const isSectionEmpty = ({ tracks, cards }: SearchSection) => tracks.length === 0 && cards.length === 0;

type ResultItem =
  | { section: SearchSection; kind: 'head' | 'note' }
  | { track: Track; key: string }
  | { card: Card; key: string }
  | (Pair & { key: string });

export const SearchResults = memo(function SearchResults({
  state,
  shown,
  bottom,
  signIn,
  again,
  head,
  Scroll,
  before,
}: {
  state: SearchState | null;
  shown: boolean;
  bottom: number;
  signIn: string | null;
  again: () => void;
  head: number;
  Scroll: (props: ScrollViewProps) => React.JSX.Element;
  /** Scrolls with the results, above them. */
  before?: React.JSX.Element;
}) {
  const clear = (part: React.ReactNode) => (
    <View style={{ flex: 1, paddingTop: head }}>
      {before}
      {part}
    </View>
  );
  if (!state || state.sections.every(({ status }) => status.type === 'Loading')) return clear(<Loading retry={again} />);
  if (state.sections.every((section) => section.status.type === 'Ready' && isSectionEmpty(section))) {
    return clear(<Hint title={t('search_no_results')} detail={state.keyword} />);
  }
  const only = state.source !== null && state.sections.length === 1 ? state.sections[0] : null;
  if (only?.status.type === 'Failed') return clear(<Loading status={only.status} provider={signIn} retry={again} />);
  return (
    <ResultsList
      key={`${state.keyword}:${state.source}:${state.tab}`}
      state={state}
      only={only}
      shown={shown}
      bottom={bottom}
      again={again}
      head={head}
      Scroll={Scroll}
      before={before}
    />
  );
});

const ResultsList = memo(function ResultsList({
  state,
  only,
  shown,
  bottom,
  again,
  head,
  Scroll,
  before,
}: {
  state: SearchState;
  only: SearchSection | null;
  shown: boolean;
  bottom: number;
  again: () => void;
  head: number;
  Scroll: (props: ScrollViewProps) => React.JSX.Element;
  before?: React.JSX.Element;
}) {
  const theme = useTheme();
  const { keyword, sections: found } = state;
  const play = useCallback((track: Track) => core.playSearchResult(keyword, track), [keyword]);
  const openMenu = useCallback((track: Track) => showTrackMenu(track), []);

  // Artists stay rows; albums and playlists are covers.
  const covers = state.tab === 'PLAYLISTS' || state.tab === 'ALBUMS';

  const abreast = useAbreast();
  const items = useMemo((): ResultItem[] => {
    const sections = only ? [only] : found;
    // Nothing is shown below a platform that is still searching: results arriving later would push it down.
    const waiting = sections.findIndex(({ status }) => status.type === 'Loading');
    const visible = waiting < 0 ? sections : sections.slice(0, waiting + 1);
    return visible.flatMap((section): ResultItem[] => {
      if (section.status.type === 'Ready' && isSectionEmpty(section)) return [];
      return [
        { section, kind: 'head' } as const,
        ...(section.status.type === 'Ready' ? [] : [{ section, kind: 'note' } as const]),
        // Later pages of results can repeat a song.
        ...section.tracks.map((track, at) => ({ track, key: `${section.provider}:${at}:${track.id}` })),
        ...(covers
          ? paired(section.cards, abreast).map(({ pair }, at) => ({ pair, key: `${section.provider}:pair:${at}:${pair[0]?.id ?? ''}` }))
          : section.cards.map((card, at) => ({ card, key: `${section.provider}:card:${at}:${card.id}` }))),
      ];
    });
  }, [only, found, covers, abreast]);

  const contentContainerStyle = useMemo(() => ({ paddingTop: head, paddingBottom: bottom }), [head, bottom]);
  const keyExtractor = useCallback(
    (item: ResultItem) => ('kind' in item ? `${item.section.provider}:${item.kind}` : item.key),
    [],
  );
  const getItemType = useCallback(
    (item: ResultItem) => ('kind' in item ? item.kind : 'track' in item ? 'track' : 'pair' in item ? 'pair' : 'card'),
    [],
  );
  const loadingMore = !!only?.loadingMore;
  const more = shown && !!only?.canLoadMore && !loadingMore;
  const onEndReached = useCallback(() => {
    if (more) core.loadMoreSearch();
  }, [more]);
  const listFooter = useMemo(() => (loadingMore ? <Spinner size={24} style={{ padding: 16 }} /> : null), [loadingMore]);
  const renderItem = useCallback(
    ({ item }: { item: ResultItem }) => {
      if ('track' in item) return <TrackRow track={item.track} onPlay={play} onMore={openMenu} />;
      if ('pair' in item) return <CoverPair pair={item.pair} />;
      if ('card' in item) return <CardRow card={item.card} />;
      const { provider, name, status, canLoadMore } = item.section;
      if (item.kind === 'head') {
        return (
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, height: 48, paddingLeft: 16, paddingRight: 4 }}>
            <Icon name={brandIcon(provider)} size={18} color={theme.accent} />
            <Text style={{ flex: 1, color: theme.foreground, fontSize: 17, fontWeight: '700' }}>{name}</Text>
            {only ? (
              <TextButton text={t('all_sources')} onPress={() => core.setSearchSource(null)} />
            ) : (
              canLoadMore && <TextButton text={t('show_all')} onPress={() => core.setSearchSource(provider)} />
            )}
          </View>
        );
      }
      if (status.type !== 'Failed') return <Spinner size={24} style={{ padding: 16 }} />;
      return (
        <View style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 16, paddingRight: 4 }}>
          <Text numberOfLines={2} style={{ flex: 1, color: theme.muted, fontSize: 13 }}>
            {formatUserError(status.error)}
          </Text>
          <Verify status={status} retry={again} />
          <TextButton text={t('retry')} onPress={again} />
        </View>
      );
    },
    [play, openMenu, theme.accent, theme.foreground, theme.muted, only, again],
  );

  return (
    <FlashList
      data={items}
      renderScrollComponent={Scroll}
      drawDistance={600}
      maintainVisibleContentPosition={{ disabled: true }}
      keyboardShouldPersistTaps="handled"
      contentContainerStyle={contentContainerStyle}
      keyExtractor={keyExtractor}
      getItemType={getItemType}
      onEndReachedThreshold={1}
      onEndReached={onEndReached}
      ListHeaderComponent={before}
      ListFooterComponent={listFooter}
      renderItem={renderItem}
    />
  );
});
