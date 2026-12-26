import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useAnimatedReaction, type SharedValue } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { CoverPair } from '../../components/Cards';
import { Actions, Connected, Cover, EmptyState, Icon, Loading, PillButton, SearchField, Spinner } from '../../components/Primitives';
import { ask, choose, confirm, Menu } from '../../components/Sheet';
import { useSwipeTabs } from '../../components/SwipeTabs';
import { BAR, TopBar, useCollapse } from '../../components/TopBar';
import { TrackRow } from '../../components/TrackRow';
import { useRefreshControl } from '../../hooks/useRefresh';
import { t } from '../../i18n';
import { pinyin } from '../../native/module';
import { Backdrop, Crystal, PAGE_CRYSTAL as CRYSTAL } from '../../native/parts';
import { Level, useBack } from '../../store/backManager';
import { core, evictPage, useCoreStore, useMotion, useSignInTo, useVisualEffects } from '../../store/coreStore';
import { nav, useNavStore, type Entry } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Note, Page, Track } from '../../types/core';
import { filterTrackIndices, paired, SORTS, sortTracks, UNSORTED, type Pair, type Sort } from '../../utils/list';
import { providerOf, routeKey } from '../../utils/route';
import { showTrackMenu } from './TrackMenuSheet';

type Item = { track: Track; at: number; note?: Note } | Pair;

/** Lazy cache of pinyin strings keyed by the immutable tracks array identity. */
const pinyinCache = new WeakMap<Track[], string[]>();

function getSearchTexts(tracks: Track[], needPinyin: boolean): string[] {
  const plain = tracks.map(({ name, artists, album, alias }) => `${name}\n${artists}\n${album}\n${alias ?? ''}`.toLowerCase());
  if (!needPinyin) return plain;
  let spelled = pinyinCache.get(tracks);
  if (!spelled) {
    spelled = pinyin(plain);
    pinyinCache.set(tracks, spelled);
  }
  return plain.map((text, at) => `${text}\n${spelled[at] ?? ''}`);
}

/** Any page made of songs: playlist, album, artist, daily, radio, recent. */
export const TrackPageScreen = memo(function TrackPageScreen({
  entry: { route, ranked },
  bottom,
  front,
}: {
  entry: Entry;
  bottom: number;
  /** Nothing covers it. */
  front: boolean;
}) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const key = routeKey(route);
  const page = useCoreStore((s) => s.pages.get(key));
  const signIn = useSignInTo(providerOf(route));
  const list = useRef<FlashListRef<Item>>(null);
  const [albums, setAlbums] = useState(false);
  const [filter, setFilter] = useState<string | null>(null);
  const { y, Scroll } = useCollapse();
  const turnTo = useCallback((at: number) => setAlbums(at === 1), []);
  const [titleMeasure, setTitleMeasure] = useState<{ title: string; width: number }>({ title: '', width: 0 });
  const [sort, setSort] = useState<Sort>(UNSORTED);
  const refresh = useRefreshControl(top + BAR);
  const filtering = filter !== null;

  useBack(Level.Screen, front && filtering, () => setFilter(null));

  const word = filter?.trim().toLowerCase() ?? '';
  useEffect(() => {
    if (word) list.current?.scrollToOffset({ offset: 0, animated: false });
  }, [word]);

  const showAlbums = albums && !!page?.albums.length && !filtering;
  const tracks = page?.tracks;
  const hasLatin = /[a-z]/.test(word);
  const texts = useMemo(() => {
    if (!tracks || !word) return [];
    return getSearchTexts(tracks, hasLatin);
  }, [tracks, word, hasLatin]);

  const order = useMemo(() => sortTracks(tracks ?? [], sort), [tracks, sort]);
  const songs = useMemo((): Item[] => {
    if (!page) return [];
    const notes = new Map(page.notes.map((note) => [note.index, note]));
    const indices = filterTrackIndices(order, word, texts);
    return indices.map((at) => ({ track: page.tracks[at], at, note: notes.get(at) }));
  }, [page, word, order, texts]);

  const covers = useMemo(() => paired(page?.albums ?? []), [page?.albums]);
  const items: Item[] = showAlbums ? covers : songs;

  const play = useCallback(
    (track: Track) => {
      if (sort.by === 'default') {
        core.playPage(route, track.id);
        return;
      }
      const pos = order.findIndex((at) => tracks?.[at] === track);
      if (pos >= 0) core.playPageInOrder(route, order, pos);
      else core.playPage(route, track.id);
    },
    [route, sort.by, order, tracks],
  );

  const playAll = useCallback(
    () => (sort.by === 'default' ? core.playPage(route, null) : core.playPageInOrder(route, order, 0)),
    [route, sort.by, order],
  );

  // The same choice again turns the order around.
  const chooseSort = useCallback(
    () =>
      choose(
        t('sort'),
        SORTS.map((s) => ({
          key: s,
          label: t(`sort_${s}`),
          detail: s === sort.by && s !== 'default' ? (sort.down ? '↓' : '↑') : undefined,
        })),
        sort.by,
        (by) => setSort({ by, down: by === sort.by && by !== 'default' && !sort.down }),
      ),
    [sort.by, sort.down],
  );
  const resetSort = useCallback(() => setSort(UNSORTED), []);

  const ready = page?.status.type === 'Ready';
  const playlistRoute = (route.type === 'Playlist' || route.type === 'Hybrid') && page?.owned ? route : undefined;
  const openTrackMenu = useCallback((track: Track) => showTrackMenu(track, playlistRoute), [playlistRoute]);

  const draw = useCallback(
    (item: Item) =>
      'track' in item ? (
        <TrackRow track={item.track} onPlay={play} onMore={openTrackMenu} number={ranked ? item.at + 1 : undefined} note={item.note} />
      ) : (
        <CoverPair pair={item.pair} />
      ),
    [play, openTrackMenu, ranked],
  );

  const onTitleWidth = useCallback(
    (width: number) => {
      const title = page?.title ?? '';
      setTitleMeasure((prev) => (prev.title === title && Math.abs(prev.width - width) < 0.5 ? prev : { title, width }));
    },
    [page?.title],
  );
  const titleWidth = titleMeasure.title === (page?.title ?? '') ? titleMeasure.width : 0;

  // An artist's songs and albums are swiped between.
  const tabbed = !!page?.albums.length && !filtering;
  const { row: swiped, around, tap, selected, panels, measure, filler } = useSwipeTabs({
    current: showAlbums ? 1 : 0,
    count: 2,
    y,
    enabled: tabbed,
    onChange: turnTo,
    scrollTo: (offset) => list.current?.scrollToOffset({ offset, animated: false }),
    panel: (at, most) =>
      (at ? covers.slice(0, Math.ceil(most / 3)) : songs.slice(0, most)).map((item, place) => (
        <View key={'track' in item ? `${item.at}:${item.track.id}` : `album:${place}:${item.pair[0]?.id ?? ''}`}>{draw(item)}</View>
      )),
  });

  const keyExtractor = useCallback(
    (item: Item) => ('track' in item ? `${item.at}:${item.track.id}` : `album:${item.pair[0]?.id ?? ''}`),
    [],
  );
  const getItemType = useCallback((item: Item) => ('track' in item ? 'track' : 'album'), []);
  const contentContainerStyle = useMemo(
    () => ({ paddingTop: filtering ? top + BAR : 0, paddingBottom: bottom }),
    [filtering, top, bottom],
  );
  const onEndReached = useCallback(() => {
    if (page?.canLoadMore && !page.loadingMore && !showAlbums && !filtering) core.loadMorePage(route);
  }, [page?.canLoadMore, page?.loadingMore, showAlbums, filtering, route]);
  const albumChoices = useMemo(
    () => [
      { key: 0, label: t('songs') },
      { key: 1, label: t('albums') },
    ],
    [],
  );
  const onAlbumsLayout = useCallback(
    (e: { nativeEvent: { layout: { y: number; height: number } } }) => measure(e.nativeEvent.layout, top + BAR),
    [measure, top],
  );
  const listHeader = useMemo(() => {
    if (!ready) return null;
    if (filtering) {
      return word && songs.length > 0 ? (
        <Text style={[styles.filterCount, { color: theme.muted }]}>{t('filter_count', songs.length)}</Text>
      ) : null;
    }
    return (
      <>
        <Header page={page} onPlay={playAll} active={front} y={y} onTitleWidth={onTitleWidth} />
        {!showAlbums && sort.by !== 'default' && (
          <View style={styles.sortRow}>
            <View style={[styles.sortChip, { backgroundColor: theme.surface }]}>
              <Pressable onPress={chooseSort} android_ripple={theme.ripple} style={styles.sortChipLabel}>
                <Icon name="sliders_horizontal" size={14} color={theme.accent} />
                <Text style={[styles.sortChipText, { color: theme.foreground }]}>
                  {`${t(`sort_${sort.by}`)} ${sort.down ? '↓' : '↑'}`}
                </Text>
              </Pressable>
              <Pressable
                onPress={resetSort}
                accessibilityRole="button"
                accessibilityLabel={t('clear')}
                android_ripple={theme.rippleBorderless}
                style={styles.sortChipClose}
              >
                <Icon name="close" size={14} color={theme.muted} />
              </Pressable>
            </View>
          </View>
        )}
        {page.albums.length > 0 && (
          <View onLayout={onAlbumsLayout}>
            <Connected
              fill
              style={{ marginHorizontal: 16, marginVertical: 7 }}
              selected={selected}
              onSelect={tap}
              choices={albumChoices}
            />
          </View>
        )}
      </>
    );
  }, [
    ready,
    filtering,
    word,
    songs.length,
    theme.muted,
    theme.surface,
    theme.ripple,
    theme.rippleBorderless,
    theme.accent,
    theme.foreground,
    page,
    playAll,
    front,
    y,
    onTitleWidth,
    showAlbums,
    sort.by,
    sort.down,
    chooseSort,
    resetSort,
    onAlbumsLayout,
    selected,
    tap,
    albumChoices,
  ]);
  const listEmpty = useMemo(
    () =>
      word ? (
        <EmptyState icon="search" title={t('search_no_results')} />
      ) : (
        <EmptyState icon="list_music" title={t('nothing_here')} />
      ),
    [word],
  );
  const listFooter = useMemo(
    () =>
      ready && page.loadingMore && !showAlbums ? (
        <Spinner size={24} style={{ padding: 16 }} />
      ) : tabbed ? (
        filler(showAlbums ? items.length * 3.5 : items.length)
      ) : null,
    [ready, page?.loadingMore, showAlbums, tabbed, filler, items.length],
  );
  const renderItem = useCallback(
    ({ item }: { item: Item }) => (tabbed ? swiped(draw(item)) : draw(item)),
    [tabbed, swiped, draw],
  );

  return (
    <View style={{ flex: 1 }}>
      {!ready ? (
        <Loading status={page?.status} provider={signIn} retry={() => core.open(route)} />
      ) : (
        around(
          <FlashList
            ref={list}
            renderScrollComponent={Scroll}
            data={items}
            drawDistance={600}
            refreshControl={filtering ? undefined : refresh}
            keyboardShouldPersistTaps="handled"
            maintainVisibleContentPosition={{ disabled: true }}
            // A playlist can hold the same song twice.
            keyExtractor={keyExtractor}
            getItemType={getItemType}
            contentContainerStyle={contentContainerStyle}
            onEndReachedThreshold={1}
            onEndReached={onEndReached}
            ListHeaderComponent={listHeader}
            ListEmptyComponent={listEmpty}
            ListFooterComponent={listFooter}
            renderItem={renderItem}
          />,
        )
      )}
      {ready && panels}
      <View pointerEvents="box-none" style={styles.bar}>
        {filtering ? (
          <View style={{ flexDirection: 'row', alignItems: 'center', height: top + BAR, paddingTop: top, paddingHorizontal: 16, backgroundColor: theme.sheet, gap: 12 }}>
            <Actions items={[{ icon: 'arrow_left', label: t('back') }]} onPress={() => setFilter(null)} />
            <SearchField autoFocus value={filter} onChange={setFilter} hint={t('filter_hint')} />
          </View>
        ) : (
          <TopBar title={page?.title ?? ''} y={y} under={CRYSTAL} width={titleWidth}>
            {ready && (
              <Menu
                groups={[
                  [
                    { icon: 'sliders_horizontal', text: t('sort'), run: chooseSort },
                    { icon: 'refresh_cw', text: t('refresh'), run: () => core.refresh() },
                  ],
                  !page?.editable
                    ? []
                    : [
                        {
                          icon: 'pencil',
                          text: t('rename'),
                          run: () =>
                            ask({
                              title: t('rename'),
                              label: t('playlist_name'),
                              action: t('save'),
                              initial: page.title,
                              run: (name) => core.renamePlaylist(route, name),
                            }),
                        },
                        {
                          icon: 'trash',
                          text: t('delete_playlist'),
                          destructive: true,
                          run: () =>
                            confirm({
                              title: t('delete_playlist'),
                              detail: t('delete_playlist_detail'),
                              action: t('delete'),
                              run: () => {
                                evictPage(route);
                                nav.back();
                                core.deletePlaylist(route);
                              },
                            }),
                        },
                      ],
                  route.type !== 'Recent'
                    ? []
                    : [
                        {
                          icon: 'trash',
                          text: t('clear_recent'),
                          destructive: true,
                          run: () =>
                            confirm({
                              title: t('clear_recent'),
                              detail: t('clear_recent_detail'),
                              action: t('clear'),
                              run: () => core.clearRecent(),
                            }),
                        },
                      ],
                ]}
              >
                {(open) => (
                  <Actions
                    items={[
                      { icon: 'search', label: t('filter_hint') },
                      { icon: 'ellipsis_vertical', label: t('more') },
                    ]}
                    onPress={(at) => {
                      if (at === 1) return open();
                      setFilter('');
                    }}
                  />
                )}
              </Menu>
            )}
          </TopBar>
        )}
      </View>
    </View>
  );
});

const Header = memo(function Header({
  page,
  onPlay,
  active,
  y,
  onTitleWidth,
}: {
  page: Page;
  onPlay: () => void;
  active: boolean;
  y: SharedValue<number>;
  onTitleWidth: (width: number) => void;
}) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const playing = useNavStore((s) => s.playing);
  const effects = useVisualEffects();
  const motion = useMotion();
  const [scrolled, setScrolled] = useState(false);
  useAnimatedReaction(
    () => y.value > 260,
    (past, before) => {
      if (past !== before) scheduleOnRN(setScrolled, past);
    },
  );
  const artist = page.route.type === 'Artist';
  const empty = page.tracks.length === 0;
  return (
    <View style={{ alignItems: 'center', paddingTop: top + BAR, paddingHorizontal: 20, paddingBottom: 12 }}>
      <Backdrop still style={StyleSheet.absoluteFill} pointerEvents="none" url={page.coverUrl} active={false} />
      <View
        style={[
          StyleSheet.absoluteFill,
          { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}${theme.dark ? '40' : '8c'}, ${theme.sheet})` },
        ]}
      />
      <View style={{ width: CRYSTAL, height: CRYSTAL, alignItems: 'center', justifyContent: 'center' }}>
        {!effects ? (
          page.route.type === 'Liked' ? (
            <Icon name="heart_filled" size={CRYSTAL * 0.5} color={theme.heart} />
          ) : (
            <Cover url={page.coverUrl} size={CRYSTAL * 0.8} radius={artist ? CRYSTAL : theme.coverRadius} />
          )
        ) : (
          <Crystal
            page
            upright={!motion}
            round={artist}
            heart={page.route.type === 'Liked'}
            url={page.coverUrl}
            active={active && !playing && !scrolled}
            style={StyleSheet.absoluteFill}
          />
        )}
      </View>
      {/* Keeps the title's place and measures it; `TopBar` draws it, and takes it along. */}
      <Text
        numberOfLines={1}
        onTextLayout={({ nativeEvent: { lines } }) => {
          if (lines[0]) onTitleWidth(lines[0].width);
        }}
        style={{ opacity: 0, fontSize: 21, lineHeight: 27, fontWeight: '700', textAlign: 'center', alignSelf: 'stretch' }}
      >
        {page.title}
      </Text>
      <Text numberOfLines={2} style={{ color: theme.muted, fontSize: 13, textAlign: 'center', marginTop: 4, marginBottom: 14 }}>
        {page.subtitle}
      </Text>
      <View style={{ flexDirection: 'row', gap: 10 }}>
        <PillButton filled icon="play" text={t('play_all')} disabled={empty} onPress={onPlay} />
        <PillButton icon="shuffle" text={t('shuffle')} disabled={empty} onPress={() => core.shufflePage(page.route)} />
        {page.collected !== null && (
          <PillButton
            icon={page.collected ? 'check' : 'plus'}
            onPress={() => core.toggleCollect(page.route)}
            text={t(artist ? (page.collected ? 'following' : 'follow') : page.collected ? 'collected' : 'collect')}
          />
        )}
      </View>
    </View>
  );
});

const styles = StyleSheet.create({
  bar: { position: 'absolute', left: 0, right: 0, top: 0 },
  filterCount: { fontSize: 13, paddingHorizontal: 16, paddingTop: 6, paddingBottom: 4 },
  sortRow: { flexDirection: 'row', justifyContent: 'center', paddingBottom: 8 },
  sortChip: { flexDirection: 'row', alignItems: 'center', borderRadius: 16, overflow: 'hidden', height: 32 },
  sortChipLabel: { flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 12, paddingRight: 6, height: 32 },
  sortChipText: { fontSize: 13, fontWeight: '500' },
  sortChipClose: { width: 32, height: 32, alignItems: 'center', justifyContent: 'center' },
});
