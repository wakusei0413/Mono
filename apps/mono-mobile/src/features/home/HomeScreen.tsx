import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { Image } from 'expo-image';
import { memo, useCallback, useEffect, useMemo, useRef } from 'react';
import { FlatList, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Tile } from '../../components/Cards';
import { brandIcon, Cover, EmptyState, Icon, Loading, PillButton, SectionTitle, TextButton, type OwnIcon } from '../../components/Primitives';
import { choose } from '../../components/Sheet';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { useRefreshControl } from '../../hooks/useRefresh';
import { usePageRoom, useWide } from '../../hooks/useWide';
import { t } from '../../i18n';
import { today } from '../../native/module';
import { Backdrop } from '../../native/parts';
import { core, currentCore, prepareCoverForPage, useAccountName, useCoreStore, useSignInTo } from '../../store/coreStore';
import { nav, subscribeTabReselect } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Account, Card, HomeDaily, HomeItem, Library, Status, Track } from '../../types/core';
import { AccountButton, useAccountItems } from '../accounts';
import { showTrackMenu } from '../tracks';

const SHELF = 124;
const HERO = 95;
const HERO_HEIGHT = 168;
const GUTTER = 12;
/** Width of the shortcuts beside the day's songs. */
const SHORTCUTS = 220;

const EMPTY_ACCOUNTS: Account[] = [];
const EMPTY_LIBRARIES: Record<string, Library> = {};
const EMPTY_PLATFORMS: string[] = [];
const EMPTY_ITEMS: HomeItem[] = [];
const EMPTY_DAILY: HomeDaily[] = [];

const retryHome = () => core.open({ type: 'Home' });

export const HomeScreen = memo(function HomeScreen({ bottom }: { bottom: number }) {
  const insets = useSafeAreaInsets();
  const { width } = usePageRoom();
  const wide = useWide();
  const home = useCoreStore((s) => s.home);
  const accounts = useCoreStore((s) => s.accounts) ?? EMPTY_ACCOUNTS;
  /** Every music source is switched off or deleted. */
  const noSources = useCoreStore((s) => s.accounts?.length === 0);
  const libraries = useCoreStore((s) => s.libraries) ?? EMPTY_LIBRARIES;
  const refresh = useRefreshControl(insets.top + BAR);
  const accountItems = useAccountItems();
  const { y, Scroll } = useCollapse('tab');
  const listRef = useRef<FlashListRef<HomeItem>>(null);

  useEffect(
    () => subscribeTabReselect('Home', () => listRef.current?.scrollToOffset({ offset: 0, animated: true })),
    [],
  );

  const columns = Math.max(2, Math.floor(width / 190));
  const tile = (width - GUTTER * (columns + 1)) / columns;

  const platforms = home?.platforms ?? EMPTY_PLATFORMS;
  const several = platforms.length > 1;
  const signedIn = useMemo(() => accounts.filter(({ user }) => user), [accounts]);
  const created = useMemo(() => signedIn.flatMap(({ provider }) => libraries[provider]?.created ?? []), [signedIn, libraries]);
  const items = home?.items ?? EMPTY_ITEMS;
  // Songs play on through the other songs of the wall.
  const tracks = useMemo(() => items.flatMap(({ track }) => track ?? []), [items]);
  // Read when a song is tapped: more songs must not draw those again that are there.
  const latestTracks = useRef(tracks);
  useEffect(() => {
    latestTracks.current = tracks;
  }, [tracks]);
  const playFrom = useCallback((track: Track) => {
    const songs = latestTracks.current;
    core.playTracks(songs, Math.max(0, songs.indexOf(track)));
  }, []);
  const homeDaily = home?.daily;
  const daily = useMemo(() => {
    if (homeDaily && homeDaily.length > 0) return homeDaily;
    const sources = platforms.length > 0 ? platforms : signedIn.map(({ provider }) => provider);
    const fallbackProviders = sources.filter((key) => accounts.find(({ provider }) => provider === key)?.hasDaily);
    if (fallbackProviders.length === 0) return EMPTY_DAILY;
    return fallbackProviders.map((provider) => ({ provider, tracks: [] as Track[] }));
  }, [homeDaily, platforms, signedIn, accounts]);
  // With more than one, the next hero peeks in from the edge.
  // On a tablet two of them stand beside each other, or a single one beside the shortcuts.
  const hero = daily.length > 1 ? (wide ? (width - 44) / 2 : width - 56) : wide ? width - 32 - 12 - SHORTCUTS : width - 32;
  const radios = useMemo(
    () => platforms.filter((key) => accounts.find(({ provider }) => provider === key)?.hasRadio),
    [platforms, accounts],
  );
  const liked = useMemo(
    () => signedIn.map(({ provider }) => provider).filter((key) => libraries[key]?.liked),
    [signedIn, libraries],
  );

  const header = useMemo(
    () => <HomeHeader daily={daily} hero={hero} several={several} radios={radios} liked={liked} created={created} />,
    [daily, hero, several, radios, liked, created],
  );

  const footer = useMemo(
    () => (
      <View>
        {home?.failed.map(({ provider, status }) => (
          <Failure key={provider} provider={provider} status={status} retry={retryHome} />
        ))}
        {noSources ? (
          <EmptyState
            icon="library"
            title={t('no_sources')}
            detail={t('no_sources_hint')}
            action={{ label: t('plugins_manage'), onPress: () => nav.plugins(true) }}
          />
        ) : (!home || home.loading || home.loadingMore) && <Loading retry={retryHome} style={{ minHeight: 120 }} />}
      </View>
    ),
    [home, noSources],
  );

  const renderItem = useCallback(
    ({ item }: { item: HomeItem }) => <HomeTile item={item} width={tile} brand={several} onPlay={playFrom} />,
    [tile, several, playFrom],
  );
  // A pile of covers and a single one are not made from each other.
  const getItemType = useCallback((item: HomeItem) => (item.card ? 'list' : 'song'), []);

  const keyExtractor = useCallback(
    ({ provider, card, track }: HomeItem, index: number) =>
      `${index}:${provider}:${card ? 'list' : 'song'}:${(card ?? track)!.id}`,
    [],
  );
  const contentContainerStyle = useMemo(() => ({ paddingHorizontal: GUTTER / 2, paddingBottom: bottom }), [bottom]);
  const canLoadMore = !!home?.canLoadMore;
  const loadingMore = !!home?.loadingMore;
  const onEndReached = useCallback(() => {
    if (canLoadMore && !loadingMore) core.loadMoreHome();
  }, [canLoadMore, loadingMore]);

  return (
    <View style={{ flex: 1 }}>
      <FlashList
        ref={listRef}
        renderScrollComponent={Scroll}
        data={items}
        masonry
        numColumns={columns}
        drawDistance={600}
        refreshControl={refresh}
        keyExtractor={keyExtractor}
        getItemType={getItemType}
        contentContainerStyle={contentContainerStyle}
        onEndReachedThreshold={2}
        onEndReached={onEndReached}
        ListHeaderComponent={header}
        ListFooterComponent={footer}
        renderItem={renderItem}
      />
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large back={false} y={y} title="Mono" items={accountItems} leading={<Image source={require('../../../assets/mono.png')} style={{ width: 40, height: 40 }} />}>
          <AccountButton />
        </TopBar>
      </View>
    </View>
  );
});

/** One playlist or song of the wall. */
const HomeTile = memo(function HomeTile({
  item: { provider, card, track },
  width,
  brand,
  onPlay,
}: {
  item: HomeItem;
  width: number;
  brand: boolean;
  onPlay: (track: Track) => void;
}) {
  const mark = brand ? brandIcon(provider) : undefined;
  return (
    <View style={styles.wallItem}>
      {card ? (
        <Tile
          width={width}
          title={card.title}
          fixedTitleHeight={false}
          cover={card.coverUrl}
          playCount={card.playCount}
          stack
          brand={mark}
          onPressIn={() => prepareCoverForPage(card.coverUrl)}
          onPress={() => nav.open(card.route, false, card)}
        />
      ) : (
        track && (
          <Tile
            width={width}
            title={track.name}
            detail={track.artists}
            cover={track.coverUrl}
            brand={mark}
            onPress={() => onPlay(track)}
            onLongPress={() => showTrackMenu(track)}
          />
        )
      )}
    </View>
  );
});

const HomeHeader = memo(function HomeHeader({
  daily,
  hero,
  several,
  radios,
  liked,
  created,
}: {
  daily: HomeDaily[];
  hero: number;
  several: boolean;
  radios: string[];
  liked: string[];
  created: Card[];
}) {
  const beside = useWide() && daily.length === 1;
  const shortcuts = (
    <View style={beside ? styles.shortcutsBeside : styles.shortcuts}>
      {radios.length > 0 && (
        <Shortcut icon="radio" text={t('radio')} onPress={() => pickPlatform(t('radio'), radios, (provider) => nav.open({ type: 'Radio', provider }))} />
      )}
      {liked.length > 0 && (
        <Shortcut icon="heart_filled" text={t('liked_short')} onPress={() => pickPlatform(t('liked_short'), liked, (provider) => nav.open({ type: 'Liked', provider }))} />
      )}
      <Shortcut icon="flame" text={t('charts')} onPress={() => nav.open({ type: 'Charts' })} />
    </View>
  );
  return (
    <View style={{ gap: 14, marginHorizontal: -GUTTER / 2, paddingBottom: 14 }}>
      <LargeTitle />
      {daily.length === 1 && (
        <View style={styles.heroSingle}>
          <DailyCard width={hero} provider={daily[0].provider} tracks={daily[0].tracks} brand={several} />
          {beside && shortcuts}
        </View>
      )}
      {daily.length > 1 && (
        <ScrollView
          horizontal
          nestedScrollEnabled
          showsHorizontalScrollIndicator={false}
          snapToInterval={hero + 12}
          decelerationRate="fast"
          style={styles.heroScroll}
          contentContainerStyle={styles.heroScrollContent}
        >
          {daily.map(({ provider, tracks }) => (
            <DailyCard key={provider} width={hero} provider={provider} tracks={tracks} brand={several} />
          ))}
        </ScrollView>
      )}
      {!beside && shortcuts}
      {created.length > 0 && <Shelf title={t('my_playlists')} cards={created} />}
    </View>
  );
});

/** The user's own playlists: a titled row that runs off the edge of the screen. */
function Shelf({ title, cards }: { title: string; cards: Card[] }) {
  const renderItem = useCallback(
    ({ item }: { item: Card }) => (
      <Tile
        width={SHELF}
        title={item.title}
        cover={item.coverUrl}
        playCount={item.playCount}
        stack
        onPressIn={() => prepareCoverForPage(item.coverUrl)}
        onPress={() => nav.open(item.route, false, item)}
      />
    ),
    [],
  );
  const keyExtractor = useCallback((item: Card, at: number) => `${at}:${item.id}`, []);
  const getItemLayout = useCallback(
    (_: ArrayLike<Card> | null | undefined, index: number) => ({ length: SHELF + 12, offset: 16 + (SHELF + 12) * index, index }),
    [],
  );
  return (
    <View style={{ gap: 10 }}>
      <View style={styles.shelfHeader}>
        <SectionTitle text={title} />
        <TextButton text={t('show_all')} onPress={() => nav.openLibraryTab(0)} />
      </View>
      <FlatList
        horizontal
        nestedScrollEnabled
        data={cards}
        keyExtractor={keyExtractor}
        showsHorizontalScrollIndicator={false}
        initialNumToRender={4}
        maxToRenderPerBatch={4}
        windowSize={5}
        getItemLayout={getItemLayout}
        contentContainerStyle={{ paddingHorizontal: 16, gap: 12 }}
        renderItem={renderItem}
      />
    </View>
  );
}

/** Opens the only platform's page, or asks which. */
function pickPlatform(title: string, platforms: string[], open: (provider: string) => void) {
  if (platforms.length === 1) return open(platforms[0]);
  const accounts = currentCore('accounts');
  choose(
    title,
    platforms.map((key) => ({ key, label: accounts?.find(({ provider }) => provider === key)?.name ?? key })),
    undefined,
    open,
  );
}

function Failure({ provider, status, retry }: { provider: string; status: Status; retry: () => void }) {
  const signIn = useSignInTo(provider);
  const name = useAccountName(provider);
  return (
    <View>
      <View style={{ paddingHorizontal: 16 }}>
        <SectionTitle text={name} />
      </View>
      <Loading status={status} provider={signIn} retry={retry} style={{ minHeight: 140 }} />
    </View>
  );
}

/** A platform's songs of today: the desktop's hero with a fanned deck of their covers. */
function DailyCard({ provider, tracks, width, brand }: { provider: string; tracks: Track[]; width: number; brand: boolean }) {
  'use no memo'; // Shows today's date, which the compiler would take for something that never changes.
  const name = useAccountName(provider);
  const first = tracks[0];
  const route = { type: 'Daily', provider } as const;
  return (
    <Pressable
      style={[styles.hero, { width }]}
      android_ripple={{ color: '#ffffff33', foreground: true }}
      onPressIn={() => prepareCoverForPage(first?.coverUrl)}
      onPress={() => nav.open(route)}
    >
      <Backdrop still style={StyleSheet.absoluteFill} pointerEvents="none" url={first?.coverUrl ?? null} active={false} />
      <View style={[StyleSheet.absoluteFill, { experimental_backgroundImage: 'linear-gradient(to right, rgba(0,0,0,0.34), rgba(0,0,0,0) 72%)' }]} />
      <View style={{ flex: 1, marginRight: 12 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
          {brand && <Icon name={brandIcon(provider)} size={13} color="#ffffffd1" />}
          <Text numberOfLines={1} style={{ flexShrink: 1, color: '#ffffffd1', fontSize: 13, fontWeight: '500' }}>
            {brand ? name : today()}
          </Text>
        </View>
        <Text style={{ color: '#fff', fontSize: 24, lineHeight: 32, fontWeight: '700' }}>{t('daily')}</Text>
        {first && (
          <Text numberOfLines={1} style={{ color: '#ffffffc7', fontSize: 13 }}>
            {`${first.name} — ${first.artists}`}
          </Text>
        )}
        <PillButton
          filled
          icon="play"
          text={t('play_all')}
          color="#1a1a1a"
          background="#ffffff"
          style={{ alignSelf: 'flex-start', marginTop: 10 }}
          onPress={() => core.playWhenReady(route)}
        />
      </View>
      <View style={{ width: HERO + 36, height: HERO, justifyContent: 'center' }}>
        {/* The first is drawn last, on top. */}
        {tracks
          .slice(0, 3)
          .map((track, at) => (
            <Pressable
              key={`${at}:${track.id}`}
              onPress={() => core.playTracks(tracks, at)}
              style={{ position: 'absolute', right: 18 * at, opacity: 1 - at * 0.17 }}
            >
              <Cover url={track.coverUrl} size={HERO * (1 - at * 0.085)} radius={10} />
            </Pressable>
          ))
          .reverse()}
      </View>
    </Pressable>
  );
}

function Shortcut({ icon, text, onPress }: { icon: OwnIcon; text: string; onPress: () => void }) {
  const theme = useTheme();
  return <PillButton icon={icon} text={text} color={theme.foreground} background={theme.surface} style={{ flex: 1, height: 48, maxHeight: 48 }} onPress={onPress} />;
}

const styles = StyleSheet.create({
  wallItem: { alignItems: 'center', paddingBottom: 14 },
  shelfHeader: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 16, paddingRight: 4 },
  heroSingle: { paddingHorizontal: 16, flexDirection: 'row', gap: 12 },
  shortcuts: { flexDirection: 'row', gap: 10, paddingHorizontal: 16 },
  shortcutsBeside: { flex: 1, gap: 10, justifyContent: 'center' },
  heroScroll: { height: HERO_HEIGHT, flexGrow: 0 },
  heroScrollContent: { paddingHorizontal: 16, gap: 12 },
  hero: {
    height: HERO_HEIGHT,
    borderRadius: 28,
    overflow: 'hidden',
    borderWidth: 1,
    borderColor: '#ffffff1a',
    backgroundColor: '#161a21',
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: 18,
  },
});
