import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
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
import { Appearing, FirstRows, Stage, useArrival } from '../../hooks/useArrival';
import { useRefreshControl } from '../../hooks/useRefresh';
import { useAbreast, usePageRoom, useWide } from '../../hooks/useWide';
import { t } from '../../i18n';
import { pinyin } from '../../native/module';
import { Backdrop, Crystal, PAGE_CRYSTAL as CRYSTAL } from '../../native/parts';
import { Level, useBack } from '../../store/backManager';
import { core, evictPage, useCoreStore, useMotion, useSignInTo, useVisualEffects } from '../../store/coreStore';
import { nav, useNavStore, type Entry } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Card, Note, Route, Track } from '../../types/core';
import { whenIdle } from '../../utils/idle';
import { filterTrackIndices, paired, SORTS, sortTracks, UNSORTED, type Pair, type Sort } from '../../utils/list';
import { providerOf, routeKey } from '../../utils/route';
import { SearchTexts } from '../../utils/searchTexts';
import { showTrackMenu } from './TrackMenuSheet';

type Item = { track: Track; at: number; note?: Note } | Pair;

const NO_TRACKS: Track[] = [];
const NO_CARDS: Card[] = [];
const NO_NOTES: Note[] = [];
const NO_ITEMS: Item[] = [];

/** The title beside the cover, on a screen with room for it: from the side of the page, and below the bar. */
const BESIDE = { left: 16 + CRYSTAL + 28, top: 44, size: 28, line: 36 };

/** What the filter searches in, kept for as long as the list of songs is. */
const searchTexts = new WeakMap<Track[], SearchTexts>();

function textsOf(tracks: Track[]): SearchTexts {
  let texts = searchTexts.get(tracks);
  if (!texts) {
    texts = new SearchTexts(tracks, pinyin);
    searchTexts.set(tracks, texts);
  }
  return texts;
}

/** Any page made of songs: playlist, album, artist, daily, radio, recent. */
export const TrackPageScreen = memo(function TrackPageScreen({
  entry: { route, ranked, preview },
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
  const wide = useWide();
  const turnTo = useCallback((at: number) => setAlbums(at === 1), []);
  const [titleMeasure, setTitleMeasure] = useState<{ title: string; width: number }>({ title: '', width: 0 });
  const [sort, setSort] = useState<Sort>(UNSORTED);
  const refresh = useRefreshControl(top + BAR);
  const filtering = filter !== null;

  useBack(Level.Screen, front && filtering, () => setFilter(null));

  // The field answers to each letter at once, the list follows when there is time.
  const typed = useDeferredValue(filter?.trim().toLowerCase() ?? '');
  const word = filtering ? typed : '';
  useEffect(() => {
    if (word) list.current?.scrollToOffset({ offset: 0, animated: false });
  }, [word]);

  const tracks = page?.tracks ?? NO_TRACKS;
  const cards = page?.albums ?? NO_CARDS;
  const noted = page?.notes ?? NO_NOTES;
  const showAlbums = albums && cards.length > 0 && !filtering;

  // Spelling thousands of songs takes a while, so it is done in parts before the first letter needs it.
  useEffect(() => {
    if (!filtering) return;
    const texts = textsOf(tracks);
    let cancel = () => {};
    const next = () => {
      if (texts.spellSome()) cancel = whenIdle(next);
    };
    cancel = whenIdle(next);
    return () => cancel();
  }, [filtering, tracks]);

  const hasLatin = /[a-z]/.test(word);

  const order = useMemo(() => sortTracks(tracks, sort), [tracks, sort]);
  const songs = useMemo((): Item[] => {
    const notes = new Map(noted.map((note) => [note.index, note]));
    const indices = word ? filterTrackIndices(order, word, hasLatin ? textsOf(tracks).spelled() : textsOf(tracks).plain) : order;
    return indices.map((at) => ({ track: tracks[at], at, note: notes.get(at) }));
  }, [tracks, noted, word, hasLatin, order]);

  const abreast = useAbreast();
  const covers = useMemo(() => paired(cards, abreast), [cards, abreast]);
  // First the page slides in with its head alone; then the rows in sight come, then those beyond them.
  const stage = useArrival();
  const arrived = stage >= Stage.Rows;
  const items: Item[] = !arrived ? NO_ITEMS : showAlbums ? covers : songs;

  // Read when a song is tapped: more songs or another order must not draw every row again.
  const latest = useRef({ order, tracks, sorted: false });
  useEffect(() => {
    latest.current = { order, tracks, sorted: sort.by !== 'default' };
  }, [order, tracks, sort.by]);
  const play = useCallback(
    (track: Track) => {
      const { order: shown, tracks: all, sorted } = latest.current;
      const pos = sorted ? shown.findIndex((at) => all[at] === track) : -1;
      if (pos >= 0) core.playPageInOrder(route, shown, pos);
      else core.playPage(route, track.id);
    },
    [route],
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
  // The rows in sight are drawn first, whenever the songs arrive; those beyond them when there is time.
  const filled = useDeferredValue(ready && stage === Stage.Settled, false);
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

  const title = page?.title || preview?.title || '';
  const onTitleWidth = useCallback(
    (width: number) => {
      setTitleMeasure((prev) => (prev.title === title && Math.abs(prev.width - width) < 0.5 ? prev : { title, width }));
    },
    [title],
  );
  const titleWidth = titleMeasure.title === title ? titleMeasure.width : 0;

  // An artist's songs and albums are swiped between.
  const tabbed = cards.length > 0 && !filtering;
  const { row: swiped, around, tap, selected, panels, measure, filler } = useSwipeTabs({
    current: showAlbums ? 1 : 0,
    count: 2,
    y,
    enabled: tabbed,
    ahead: stage === Stage.Settled,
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
  const loadingMore = !!page?.loadingMore;
  const more = arrived && !!page?.canLoadMore && !loadingMore && !showAlbums && !filtering;
  const onEndReached = useCallback(() => {
    if (more) core.loadMorePage(route);
  }, [more, route]);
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
  const subtitle = page?.subtitle ?? '';
  // The one it opened with stays: the page may name the same picture by another address.
  const coverUrl = preview?.coverUrl ?? page?.coverUrl ?? null;
  const failed = page?.status.type === 'Failed';
  /** There is something to show above the songs. */
  const headed = ready || (!failed && title !== '');
  const collected = page?.collected ?? null;
  const empty = tracks.length === 0;
  const withAlbums = cards.length > 0;
  const listHeader = useMemo(() => {
    if (!headed) return null;
    if (filtering) {
      return word && songs.length > 0 ? (
        <Text style={[styles.filterCount, { color: theme.muted }]}>{t('filter_count', songs.length)}</Text>
      ) : null;
    }
    return (
      <>
        <Header
          route={route}
          title={title}
          subtitle={subtitle}
          coverUrl={coverUrl}
          collected={collected}
          empty={empty}
          ready={ready}
          onPlay={playAll}
          active={front}
          y={y}
          onTitleWidth={onTitleWidth}
        />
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
        {withAlbums && (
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
    headed,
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
    route,
    title,
    subtitle,
    coverUrl,
    collected,
    empty,
    withAlbums,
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
      !arrived ? null : !ready ? (
        <Spinner style={{ padding: 32 }} />
      ) : word ? (
        <EmptyState icon="search" title={t('search_no_results')} />
      ) : (
        <EmptyState icon="list_music" title={t('nothing_here')} />
      ),
    [word, arrived, ready],
  );
  const listFooter = useMemo(
    () =>
      ready && loadingMore && !showAlbums ? (
        <Spinner size={24} style={{ padding: 16 }} />
      ) : tabbed ? (
        filler(showAlbums ? items.length * 3.5 : items.length)
      ) : null,
    [ready, loadingMore, showAlbums, tabbed, filler, items.length],
  );
  const renderItem = useCallback(
    ({ item }: { item: Item }) => <Appearing>{tabbed ? swiped(draw(item)) : draw(item)}</Appearing>,
    [tabbed, swiped, draw],
  );

  return (
    <FirstRows.Provider value={!filled}>
      <View style={{ flex: 1 }}>
        {!headed ? (
          <Loading status={page?.status} provider={signIn} retry={() => core.open(route)} />
        ) : (
          around(
            <FlashList
              ref={list}
              renderScrollComponent={Scroll}
              data={items}
              drawDistance={filled ? 600 : 60}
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
            <TopBar title={title} y={y} under={wide ? BESIDE.top : CRYSTAL} place={wide ? BESIDE : undefined} width={titleWidth}>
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
    </FirstRows.Provider>
  );
});

const Header = memo(function Header({
  route,
  title,
  subtitle,
  coverUrl,
  collected,
  empty,
  ready,
  onPlay,
  active,
  y,
  onTitleWidth,
}: {
  route: Route;
  title: string;
  subtitle: string;
  coverUrl: string | null;
  /** Null for what cannot be collected. */
  collected: boolean | null;
  empty: boolean;
  /** Its songs are known. */
  ready: boolean;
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
    () => y.get() > 260,
    (past, before) => {
      if (past !== before) scheduleOnRN(setScrolled, past);
    },
  );
  const artist = route.type === 'Artist';
  const wide = useWide();
  const { beside } = usePageRoom();
  const size = wide ? CRYSTAL : CRYSTAL * 0.8;
  return (
    <View style={[{ paddingTop: top + BAR, paddingHorizontal: 20, paddingBottom: 12 }, wide ? styles.beside : styles.above]}>
      <Backdrop still style={StyleSheet.absoluteFill} pointerEvents="none" url={coverUrl} active={false} />
      <View
        style={[
          StyleSheet.absoluteFill,
          { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}${theme.dark ? '40' : '8c'}, ${theme.sheet})` },
        ]}
      />
      {/* No edge towards the column. */}
      {beside && <View style={[StyleSheet.absoluteFill, { experimental_backgroundImage: `linear-gradient(to right, ${theme.sheet}, ${theme.sheet}00 45%)` }]} />}
      <View style={{ width: CRYSTAL, height: CRYSTAL, alignItems: 'center', justifyContent: 'center' }}>
        {!effects ? (
          route.type === 'Liked' ? (
            <Icon name="heart_filled" size={CRYSTAL * 0.5} color={theme.heart} />
          ) : (
            <Cover url={coverUrl} size={size} radius={artist ? CRYSTAL : theme.coverRadius} />
          )
        ) : (
          <Crystal
            page
            upright={!motion}
            round={artist}
            heart={route.type === 'Liked'}
            url={coverUrl}
            active={active && !playing && !scrolled}
            style={StyleSheet.absoluteFill}
          />
        )}
      </View>
      <View style={wide ? styles.words : styles.above}>
        {/* Keeps the title's place and measures it; `TopBar` draws it, and takes it along. */}
        <Text
          numberOfLines={1}
          onTextLayout={({ nativeEvent: { lines } }) => {
            if (lines[0]) onTitleWidth(lines[0].width);
          }}
          style={{
            opacity: 0,
            fontSize: wide ? BESIDE.size : 21,
            lineHeight: wide ? BESIDE.line : 27,
            fontWeight: '700',
            textAlign: wide ? 'left' : 'center',
            alignSelf: 'stretch',
          }}
        >
          {title}
        </Text>
        <Text numberOfLines={2} style={{ color: theme.muted, fontSize: 13, minHeight: 18, textAlign: wide ? 'left' : 'center', marginTop: 4, marginBottom: 14 }}>
          {subtitle}
        </Text>
        <View style={{ flexDirection: 'row', gap: 10, minHeight: 40 }}>
          {ready && (
            <>
              <PillButton filled icon="play" text={t('play_all')} disabled={empty} onPress={onPlay} />
              <PillButton icon="shuffle" text={t('shuffle')} disabled={empty} onPress={() => core.shufflePage(route)} />
              {collected !== null && (
                <PillButton
                  icon={collected ? 'check' : 'plus'}
                  onPress={() => core.toggleCollect(route)}
                  text={t(artist ? (collected ? 'following' : 'follow') : collected ? 'collected' : 'collect')}
                />
              )}
            </>
          )}
        </View>
      </View>
    </View>
  );
});

const styles = StyleSheet.create({
  bar: { position: 'absolute', left: 0, right: 0, top: 0 },
  above: { alignItems: 'center', alignSelf: 'stretch' },
  beside: { flexDirection: 'row', gap: 28, paddingLeft: 16, paddingBottom: 24 },
  words: { flex: 1, paddingTop: BESIDE.top },
  filterCount: { fontSize: 13, paddingHorizontal: 16, paddingTop: 6, paddingBottom: 4 },
  sortRow: { flexDirection: 'row', justifyContent: 'center', paddingBottom: 8 },
  sortChip: { flexDirection: 'row', alignItems: 'center', borderRadius: 16, overflow: 'hidden', height: 32 },
  sortChipLabel: { flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 12, paddingRight: 6, height: 32 },
  sortChipText: { fontSize: 13, fontWeight: '500' },
  sortChipClose: { width: 32, height: 32, alignItems: 'center', justifyContent: 'center' },
});
