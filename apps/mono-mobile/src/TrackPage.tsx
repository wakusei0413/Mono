import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useSignInTo } from './accounts';
import { call, native, providerOf, routeKey, useCore, useMotion, useVisualEffects, type Note, type Page, type Track } from './core';
import { CoverPair, paired, type Pair } from './Items';
import { Level, nav, useBack, useNav, type Entry } from './nav';
import { Backdrop, Crystal, PAGE_CRYSTAL as CRYSTAL } from './parts';
import { ask, choose, confirm, Menu } from './Sheet';
import { useSwipeTabs } from './SwipeTabs';
import { t } from './text';
import { useTheme } from './theme';
import { TrackRow } from './TrackRow';
import { BAR, TopBar, useCollapse } from './TopBar';
import { Actions, Connected, Cover, Icon, Loading, PillButton, SearchField, Spinner, useRefresh } from './widgets';


type Item = { track: Track; at: number; note?: Note } | Pair;
const SORTS = ['default', 'title', 'album', 'duration'] as const;
type Sort = { by: (typeof SORTS)[number]; down: boolean };
const UNSORTED: Sort = { by: 'default', down: false };

/** The places of the songs in another order. */
function sorted(tracks: Track[], { by, down }: Sort): number[] {
  const places = tracks.map((_, at) => at);
  if (by === 'default') return places;
  const key = tracks.map(({ name, album, durationMs }) => (by === 'title' ? name.toLowerCase() : by === 'album' ? album.toLowerCase() : durationMs));
  const compare = (a: number, b: number) => (key[a] < key[b] ? -1 : key[a] > key[b] ? 1 : 0);
  return places.sort((a, b) => (down ? compare(b, a) : compare(a, b)));
}

/** Any page made of songs: playlist, album, artist, daily, radio, recent. */
export const TrackPage = memo(function TrackPage({ entry: { route, ranked }, bottom, front }: { entry: Entry; bottom: number; /** Nothing covers it. */ front: boolean }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const key = routeKey(route);
  const page = useCore('pages', (pages) => pages?.get(key));
  const signIn = useSignInTo(providerOf(route));
  const list = useRef<FlashListRef<Item>>(null);
  const [albums, setAlbums] = useState(false);
  const [filter, setFilter] = useState<string | null>(null);
  const [scrolled, setScrolled] = useState(false);
  const { y, Scroll } = useCollapse();
  const turnTo = useCallback((at: number) => setAlbums(at === 1), []);
  const [titleWidth, setTitleWidth] = useState(0);
  const [sort, setSort] = useState(UNSORTED);
  const refresh = useRefresh(top + BAR);
  const filtering = filter !== null;
  useBack(Level.Screen, front && filtering, () => setFilter(null));
  const word = filter?.trim().toLowerCase() ?? '';
  useEffect(() => { if (word) list.current?.scrollToOffset({ offset: 0, animated: false }); }, [word]);
  const showAlbums = albums && !!page?.albums.length && !filtering;
  const tracks = page?.tracks;
  const latin = /[a-z]/.test(word);
  const texts = useMemo(() => {
    if (!tracks || !filtering) return [];
    const plain = tracks.map(({ name, artists, album, alias }) => `${name}\n${artists}\n${album}\n${alias ?? ''}`.toLowerCase());
    // Chinese can also be found by its pinyin or the initials of that.
    const spelled = latin ? native.pinyin(plain) : [];
    return plain.map((text, at) => (latin ? `${text}\n${spelled[at]}` : text));
  }, [tracks, filtering, latin]);
  const order = useMemo(() => sorted(tracks ?? [], sort), [tracks, sort]);
  const songs = useMemo((): Item[] => {
    if (!page) return [];
    const notes = new Map(page.notes.map((note) => [note.index, note]));
    const words = word.split(/\s+/);
    return (word ? order.filter((at) => words.every((part) => texts[at]?.includes(part))) : order).map((at) => ({ track: page.tracks[at], at, note: notes.get(at) }));
  }, [page, word, order, texts]);
  const covers = useMemo(() => paired(page?.albums ?? []), [page?.albums]);
  const items: Item[] = showAlbums ? covers : songs;
  const play = useCallback((track: Track) => {
    if (sort.by === 'default') call('playPage', route, track.id);
    else call('playPageInOrder', route, order, order.findIndex((at) => tracks?.[at] === track));
  }, [route, sort, order, tracks]);
  const playAll = () => (sort.by === 'default' ? call('playPage', route, null) : call('playPageInOrder', route, order, 0));
  // The same choice again turns the order around.
  const chooseSort = () => choose(
    t('sort'), SORTS.map((key) => ({ key, label: t(`sort_${key}`), detail: key === sort.by && key !== 'default' ? (sort.down ? '↓' : '↑') : undefined })), sort.by,
    (by) => setSort({ by, down: by === sort.by && by !== 'default' && !sort.down }),
  );
  const ready = page?.status.type === 'Ready';
  const playlist = (route.type === 'Playlist' || route.type === 'Hybrid') && page?.owned ? route.id : undefined;
  const draw = (item: Item) => ('track' in item
    ? <TrackRow track={item.track} onPlay={play} number={ranked ? item.at + 1 : undefined} note={item.note} playlist={playlist} />
    : <CoverPair pair={item.pair} />);
  // An artist's songs and albums are swiped between.
  const tabbed = !!page?.albums.length && !filtering;
  const { row: swiped, around, tap, selected, panels, measure, filler } = useSwipeTabs({
    current: showAlbums ? 1 : 0, count: 2, y, enabled: tabbed, onChange: turnTo, scrollTo: (offset) => list.current?.scrollToOffset({ offset, animated: false }),
    panel: (at, most) => (at ? covers.slice(0, most / 3) : songs.slice(0, most)).map((item, place) => <View key={place}>{draw(item)}</View>),
  });
  const row = (children: React.ReactNode) => (tabbed ? swiped(children) : children);
  return (
    <View style={{ flex: 1 }}>
      {!ready ? <Loading status={page?.status} provider={signIn} retry={() => call('open', route)} /> : around(
        <FlashList
          ref={list} renderScrollComponent={Scroll} data={items} refreshControl={filtering ? undefined : refresh} keyboardShouldPersistTaps="handled"
          maintainVisibleContentPosition={{ disabled: true }}
          // A playlist can hold the same song twice.
          keyExtractor={(item) => ('track' in item ? `${item.at} ${item.track.id}` : `album ${item.pair[0].id}`)}
          getItemType={(item) => ('track' in item ? 'track' : 'album')}
          contentContainerStyle={{ paddingTop: filtering ? top + BAR : 0, paddingBottom: bottom }}
          onScroll={({ nativeEvent }) => setScrolled(nativeEvent.contentOffset.y > 260)}
          onEndReachedThreshold={1}
          onEndReached={() => { if (page.canLoadMore && !page.loadingMore && !showAlbums && !filtering) call('loadMorePage', route); }}
          ListHeaderComponent={filtering ? null : (
            <>
              <Header page={page} onPlay={playAll} active={front && !scrolled} onTitleWidth={setTitleWidth} />
              {page.albums.length > 0 && (
                <View onLayout={(e) => measure(e.nativeEvent.layout, top + BAR)}>
                  <Connected fill style={{ marginHorizontal: 16, marginVertical: 7 }} selected={selected} onSelect={tap} choices={[{ key: 0, label: t('songs') }, { key: 1, label: t('albums') }]} />
                </View>
              )}
            </>
          )}
          ListEmptyComponent={word ? <Text style={{ color: theme.muted, fontSize: 14, padding: 24 }}>{t('search_no_results')}</Text> : null}
          ListFooterComponent={page.loadingMore && !showAlbums ? <Spinner size={24} style={{ padding: 16 }} /> : tabbed ? filler(showAlbums ? items.length * 3.5 : items.length) : null}
          renderItem={({ item }) => <>{row(draw(item))}</>}
        />,
      )}
      {ready && panels}
      <View style={styles.bar}>
        {filtering ? (
          <View style={{ flexDirection: 'row', alignItems: 'center', height: top + BAR, paddingTop: top, paddingHorizontal: 16, backgroundColor: theme.sheet, gap: 12 }}>
            <Actions items={[{ icon: 'arrow_left', label: t('back') }]} onPress={() => setFilter(null)} />
            <SearchField autoFocus value={filter} onChange={setFilter} hint={t('filter_hint')} />
          </View>
        ) : (
          <TopBar title={page?.title ?? ''} y={y} under={CRYSTAL} width={titleWidth}>
            {ready && (
              <>
                <Menu
                  groups={[
                    [
                      { icon: 'sliders_horizontal', text: t('sort'), run: chooseSort },
                      { icon: 'refresh_cw', text: t('refresh'), run: () => call('refresh') },
                    ],
                    !page?.editable ? [] : [
                      { icon: 'pencil', text: t('rename'), run: () => ask({ title: t('rename'), label: t('playlist_name'), action: t('save'), initial: page.title, run: (name) => call('renamePlaylist', route, name) }) },
                      {
                        icon: 'trash', text: t('delete_playlist'), destructive: true,
                        run: () => confirm({ title: t('delete_playlist'), detail: t('delete_playlist_detail'), action: t('delete'), run: () => { nav.back(); call('deletePlaylist', route); } }),
                      },
                    ],
                    route.type !== 'Recent' ? [] : [{
                      icon: 'trash', text: t('clear_recent'), destructive: true,
                      run: () => confirm({ title: t('clear_recent'), detail: t('clear_recent_detail'), action: t('clear'), run: () => call('clearRecent') }),
                    }],
                  ]}
                >{(open) => (
                  <Actions
                    items={[{ icon: 'search', label: t('filter_hint') }, { icon: 'ellipsis_vertical', label: t('more') }]}
                    onPress={(at) => { if (at === 1) return open(); setScrolled(false); setFilter(''); }}
                  />
                )}</Menu>
              </>
            )}
          </TopBar>
        )}
      </View>
    </View>
  );
});

function Header({ page, onPlay, active, onTitleWidth }: { page: Page; onPlay: () => void; active: boolean; onTitleWidth: (width: number) => void }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const playing = useNav((nav) => nav.playing);
  const effects = useVisualEffects();
  const motion = useMotion();
  const artist = page.route.type === 'Artist';
  const empty = page.tracks.length === 0;
  return (
    <View style={{ alignItems: 'center', paddingTop: top + BAR, paddingHorizontal: 20, paddingBottom: 12 }}>
      <Backdrop still style={StyleSheet.absoluteFill} pointerEvents="none" url={page.coverUrl} active={false} />
      <View style={[StyleSheet.absoluteFill, { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}${theme.dark ? '40' : '8c'}, ${theme.sheet})` }]} />
      <View style={{ width: CRYSTAL, height: CRYSTAL, alignItems: 'center', justifyContent: 'center' }}>
        {!effects ? (page.route.type === 'Liked' ? <Icon name="heart_filled" size={CRYSTAL * 0.5} color={theme.heart} /> : <Cover url={page.coverUrl} size={CRYSTAL * 0.8} radius={artist ? CRYSTAL : theme.coverRadius} />)
          : <Crystal page upright={!motion} round={artist} heart={page.route.type === 'Liked'} url={page.coverUrl} active={active && !playing} style={StyleSheet.absoluteFill} />}
      </View>
      {/* Keeps the title's place and measures it; `TopBar` draws it, and takes it along. */}
      <Text
        numberOfLines={1} onTextLayout={({ nativeEvent: { lines } }) => { if (lines[0]) onTitleWidth(lines[0].width); }}
        style={{ opacity: 0, fontSize: 21, lineHeight: 27, fontWeight: '700', textAlign: 'center', alignSelf: 'stretch' }}
      >{page.title}</Text>
      <Text numberOfLines={2} style={{ color: theme.muted, fontSize: 13, textAlign: 'center', marginTop: 4, marginBottom: 14 }}>{page.subtitle}</Text>
      <View style={{ flexDirection: 'row', gap: 10 }}>
        <PillButton filled icon="play" text={t('play_all')} disabled={empty} onPress={onPlay} />
        <PillButton icon="shuffle" text={t('shuffle')} disabled={empty} onPress={() => call('shufflePage', page.route)} />
        {page.collected !== null && (
          <PillButton
            icon={page.collected ? 'check' : 'plus'} onPress={() => call('toggleCollect', page.route)}
            text={t(artist ? (page.collected ? 'following' : 'follow') : page.collected ? 'collected' : 'collect')}
          />
        )}
      </View>
    </View>
  );
}

const styles = StyleSheet.create({ bar: { position: 'absolute', left: 0, right: 0, top: 0 } });
