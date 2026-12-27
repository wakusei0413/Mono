import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { CardRow, CoverPair } from '../../components/Cards';
import { Actions, brandIcon, Connected, EmptyState, type IconName } from '../../components/Primitives';
import { useSwipeTabs } from '../../components/SwipeTabs';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { useRefreshControl } from '../../hooks/useRefresh';
import { useAbreast } from '../../hooks/useWide';
import { t } from '../../i18n';
import { useCoreStore, useSource } from '../../store/coreStore';
import { nav, subscribeTabReselect, useNavStore } from '../../store/navStore';
import { HYBRID, LOCAL, type Account, type Card, type Library } from '../../types/core';
import { paired, type Pair } from '../../utils/list';
import { providerOf } from '../../utils/route';
import { SourceFilter } from '../accounts';
import { newPlaylist } from '../tracks';

const EMPTY_ACCOUNTS: Account[] = [];
const EMPTY_LIBRARIES: Record<string, Library> = {};

/** Playlists are rows; albums and artists are covers, two in a row of about this many rows' height. */
const COVERS: Record<number, number> = { 2: 3.5, 3: 2.9 };

const cardBrand = (card: Card) => brandIcon(providerOf(card.route) ?? HYBRID);
const keyOfItem = (item: Card | Pair) => {
  const card = 'pair' in item ? item.pair[0] : item;
  return `${providerOf(card.route) ?? HYBRID}:${card.id}`;
};

/** Playlists, albums, and artists across every platform or one. */
export const LibraryScreen = memo(function LibraryScreen({ bottom }: { bottom: number }) {
  const { top } = useSafeAreaInsets();
  const accounts = useCoreStore((s) => s.accounts) ?? EMPTY_ACCOUNTS;
  const libraries = useCoreStore((s) => s.libraries) ?? EMPTY_LIBRARIES;
  const source = useSource();
  const refresh = useRefreshControl(top + BAR);
  const { y, Scroll } = useCollapse('tab');

  /** `null` shows all of them together. */
  const [filter, setFilter] = useState<string | null>(null);
  const picked = useNavStore((s) => s.libraryTab);

  const mixed = filter === null;
  const phone = filter === LOCAL;
  const account = phone ? undefined : accounts.find(({ provider }) => provider === filter) ?? source;

  const shown = useMemo(() => {
    if (!mixed) return [filter];
    const signedIn = accounts.filter(({ user }) => user);
    return [...signedIn.map(({ provider }) => provider), LOCAL];
  }, [mixed, filter, accounts]);

  const groups = useMemo(() => {
    const all = (mixed ? [HYBRID, ...shown] : shown).flatMap((provider) => libraries[provider] ?? []);
    return [
      { label: t('created'), cards: all.flatMap(({ created }) => created) },
      { label: t('collected_tab'), cards: all.flatMap(({ collected }) => collected) },
      { label: t('albums'), cards: all.flatMap(({ albums }) => albums) },
      { label: t('artists'), cards: all.flatMap(({ artists }) => artists) },
    ];
  }, [mixed, shown, libraries]);

  // Most people collect more playlists than they make.
  const tab = picked ?? (!groups[0].cards.length && groups[1].cards.length ? 1 : 0);
  const list = useRef<FlashListRef<Card | Pair>>(null);
  const brandOf = mixed ? cardBrand : undefined;

  useEffect(
    () => subscribeTabReselect('Library', () => list.current?.scrollToOffset({ offset: 0, animated: true })),
    [],
  );

  const abreast = useAbreast();
  const rowsByTab = useMemo(
    () => groups.map((group, idx): (Card | Pair)[] => (idx in COVERS ? paired(group.cards, abreast) : group.cards)),
    [groups, abreast],
  );
  const rows = rowsByTab[tab];
  // Another tab starts with the rows in sight; those beyond them follow when there is time.
  const settled = useDeferredValue(tab) === tab;

  const draw = useCallback(
    (item: Card | Pair) => ('pair' in item ? <CoverPair pair={item.pair} brandOf={brandOf} /> : <CardRow card={item} brand={brandOf?.(item)} />),
    [brandOf],
  );

  const emptyIconFor = (at: number): IconName => (at === 2 ? 'disc_3' : at === 3 ? 'mic_vocal' : 'list_music');

  const { row, around, tap, selected, panels, measure, filler } = useSwipeTabs({
    current: tab,
    count: groups.length,
    y,
    onChange: nav.setLibraryTab,
    scrollTo: (offset) => list.current?.scrollToOffset({ offset, animated: false }),
    panel: (at, most) =>
      groups[at].cards.length ? (
        rowsByTab[at].slice(0, at in COVERS ? Math.ceil(most / 2.9) : most).map((item, place) => (
          <View key={`${place}:${keyOfItem(item)}`}>{draw(item)}</View>
        ))
      ) : (
        <EmptyState icon={emptyIconFor(at)} title={t('nothing_here')} />
      ),
  });

  const tabChoices = useMemo(() => groups.map(({ label }, key) => ({ key, label })), [groups]);
  const canCreate = phone || mixed || !!account?.user;
  const onSelectFilter = useCallback((key: string | null) => {
    setFilter(key);
    nav.setLibraryTab(null);
  }, []);
  const onTabsLayout = useCallback(
    (e: { nativeEvent: { layout: { y: number; height: number } } }) => measure(e.nativeEvent.layout, top + BAR),
    [measure, top],
  );
  const onCreate = useCallback(() => newPlaylist(mixed ? [HYBRID, ...shown] : shown), [mixed, shown]);
  const newPlaylistAction = useMemo(() => [{ icon: 'plus' as const, label: t('new_playlist') }], []);

  const header = useMemo(
    () => (
      <View>
        <LargeTitle />
        <SourceFilter selected={filter} onSelect={onSelectFilter} style={{ marginBottom: 6 }} />
        <View onLayout={onTabsLayout} style={{ paddingHorizontal: 16, paddingVertical: 7 }}>
          <Connected fill choices={tabChoices} selected={selected} onSelect={tap} />
        </View>
      </View>
    ),
    [filter, onSelectFilter, onTabsLayout, tabChoices, selected, tap],
  );

  const getItemType = useCallback((item: Card | Pair) => ('pair' in item ? 'pair' : 'card'), []);
  const keyExtractor = useCallback((item: Card | Pair, at: number) => `${tab}:${at}:${keyOfItem(item)}`, [tab]);
  const contentContainerStyle = useMemo(() => ({ paddingBottom: bottom }), [bottom]);
  const listFooter = useMemo(() => filler(rows.length * (COVERS[tab] ?? 1)), [filler, tab, rows.length]);
  const listEmpty = useMemo(
    () =>
      row(
        <EmptyState
          icon={emptyIconFor(tab)}
          title={t('nothing_here')}
          action={tab === 0 && canCreate ? { label: t('new_playlist'), onPress: onCreate } : undefined}
        />,
      ),
    [row, tab, canCreate, onCreate],
  );
  const renderItem = useCallback(({ item }: { item: Card | Pair }) => row(draw(item)), [row, draw]);

  return (
    <View style={{ flex: 1 }}>
      {around(
        <FlashList
          renderScrollComponent={Scroll}
          ref={list}
          data={rows}
          drawDistance={settled ? 600 : 60}
          refreshControl={refresh}
          getItemType={getItemType}
          keyExtractor={keyExtractor}
          ListFooterComponent={listFooter}
          maintainVisibleContentPosition={{ disabled: true }}
          ListHeaderComponent={header}
          contentContainerStyle={contentContainerStyle}
          ListEmptyComponent={listEmpty}
          renderItem={renderItem}
        />,
      )}
      {panels}
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large back={false} y={y} title={t('library')}>
          {canCreate && <Actions items={newPlaylistAction} onPress={onCreate} />}
        </TopBar>
      </View>
    </View>
  );
});
