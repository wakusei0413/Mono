import { FlashList } from '@shopify/flash-list';
import { Image } from 'expo-image';
import { memo, useMemo, useState } from 'react';
import { FlatList, Pressable, ScrollView, StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { AccountButton, useSignInTo } from './accounts';
import { call, current, native, useCore, type Card, type States, type Status, type Track } from './core';
import { Tile } from './Items';
import { nav } from './nav';
import { Backdrop, prepare } from './parts';
import { choose } from './Sheet';
import { t } from './text';
import { useTheme } from './theme';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from './TopBar';
import { showTrackMenu } from './TrackMenu';
import { brandIcon, Connected, Cover, Icon, Loading, SectionTitle, PillButton, useRefresh, type OwnIcon } from './widgets';

const SHELF = 124;
const HERO = 95;

type Entry = States['home']['items'][number];
const GUTTER = 12;

export const Home = memo(function Home({ bottom }: { bottom: number }) {
  const insets = useSafeAreaInsets();
  const { width } = useWindowDimensions();
  const home = useCore('home');
  const accounts = useCore('accounts') ?? [];
  const libraries = useCore('libraries') ?? {};
  const refresh = useRefresh(insets.top + BAR);
  const { y, Scroll } = useCollapse('tab');
  const [columns] = useState(() => Math.max(2, Math.floor(width / 190)));
  const platforms = home?.platforms ?? [];
  const several = platforms.length > 1;
  const signedIn = accounts.filter(({ user }) => user);
  const created = signedIn.flatMap(({ provider }) => libraries[provider]?.created ?? []);
  const items = home?.items ?? [];
  // Songs play on through the other songs of the wall.
  const tracks = useMemo(() => items.flatMap(({ track }) => track ?? []), [items]);
  const daily = home?.daily ?? [];
  // With more than one, the next hero peeks in from the edge.
  const hero = daily.length > 1 ? width - 56 : width - 32;
  const radios = platforms.filter((key) => accounts.find(({ provider }) => provider === key)?.hasRadio);
  const liked = signedIn.map(({ provider }) => provider).filter((key) => libraries[key]?.liked);
  const retry = () => call('open', { type: 'Home' });
  const tile = (width - GUTTER * (columns + 1)) / columns;
  return (
    <View style={{ flex: 1 }}>
    <FlashList
      renderScrollComponent={Scroll} data={items} masonry numColumns={columns} refreshControl={refresh}
      keyExtractor={({ provider, card, track }: Entry) => `${provider} ${card ? 'list' : 'song'} ${(card ?? track)!.id}`}
      contentContainerStyle={{ paddingHorizontal: GUTTER / 2, paddingBottom: bottom }}
      onEndReachedThreshold={2} onEndReached={() => { if (home?.canLoadMore && !home.loadingMore) call('loadMoreHome'); }}
      ListHeaderComponent={
        <View style={{ gap: 14, marginHorizontal: -GUTTER / 2, paddingBottom: 14 }}>
          <LargeTitle />
          {daily.length > 0 && (
            <ScrollView horizontal showsHorizontalScrollIndicator={false} snapToInterval={hero + 12} decelerationRate="fast" contentContainerStyle={{ paddingHorizontal: 16, gap: 12 }}>
              {daily.map(({ provider, tracks }) => <Daily key={provider} width={hero} provider={provider} tracks={tracks} brand={several} />)}
            </ScrollView>
          )}
          <View style={{ flexDirection: 'row', gap: 10, paddingHorizontal: 16 }}>
            {radios.length > 0 && <Shortcut icon="radio" text={t('radio')} onPress={() => pickPlatform(t('radio'), radios, (provider) => nav.open({ type: 'Radio', provider }))} />}
            {liked.length > 0 && <Shortcut icon="heart_filled" text={t('liked_short')} onPress={() => pickPlatform(t('liked_short'), liked, (provider) => nav.open({ type: 'Liked', provider }))} />}
            <Shortcut icon="flame" text={t('charts')} onPress={() => nav.open({ type: 'Charts' })} />
          </View>
          {created.length > 0 && <Shelf title={t('my_playlists')} cards={created} />}
        </View>
      }
      ListFooterComponent={
        <View>
          {home?.failed.map(({ provider, status }) => <Failure key={provider} provider={provider} status={status} retry={retry} />)}
          {(!home || home.loading || home.loadingMore) && <Loading retry={retry} style={{ minHeight: 120 }} />}
        </View>
      }
      renderItem={({ item: { provider, card, track } }: { item: Entry }) => (
        <View style={{ alignItems: 'center', paddingBottom: 14 }}>
          {card
            ? <Tile width={tile} title={card.title} detail="" cover={card.coverUrl} playCount={card.playCount} brand={several ? brandIcon(provider) : undefined} onPressIn={() => prepare(card.coverUrl)} onPress={() => nav.open(card.route)} />
            : <Tile width={tile} title={track!.name} detail={track!.artists} cover={track!.coverUrl} brand={several ? brandIcon(provider) : undefined} onPress={() => call('playTracks', tracks, tracks.indexOf(track!))} onLongPress={() => showTrackMenu(track!)} />}
        </View>
      )}
    />
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large back={false} y={y} title="Mono" leading={<Image source={require('../assets/mono.png')} style={{ width: 40, height: 40 }} />}><AccountButton /></TopBar>
      </View>
    </View>
  );
});

/** The user's own playlists: a titled row that runs off the edge of the screen. */
function Shelf({ title, cards }: { title: string; cards: Card[] }) {
  return (
    <View style={{ gap: 10 }}>
      <View style={{ paddingHorizontal: 16 }}><SectionTitle text={title} /></View>
      <FlatList
        horizontal data={cards} keyExtractor={(item, at) => `${at} ${item.id}`} showsHorizontalScrollIndicator={false}
        initialNumToRender={4} maxToRenderPerBatch={4} windowSize={5} getItemLayout={(_, index) => ({ length: SHELF + 12, offset: 16 + (SHELF + 12) * index, index })}
        contentContainerStyle={{ paddingHorizontal: 16, gap: 12 }}
        renderItem={({ item }) => <Tile width={SHELF} title={item.title} cover={item.coverUrl} playCount={item.playCount} onPressIn={() => prepare(item.coverUrl)} onPress={() => nav.open(item.route)} />}
      />
    </View>
  );
}

const nameOf = (key: string) => current('accounts')?.find(({ provider }) => provider === key)?.name ?? key;

/** Opens the only platform's page, or asks which. */
function pickPlatform(title: string, platforms: string[], open: (provider: string) => void) {
  if (platforms.length === 1) return open(platforms[0]);
  choose(title, platforms.map((key) => ({ key, label: nameOf(key) })), undefined, open);
}

function Failure({ provider, status, retry }: { provider: string; status: Status; retry: () => void }) {
  const signIn = useSignInTo(provider);
  return (
    <View>
      <View style={{ paddingHorizontal: 16 }}><SectionTitle text={nameOf(provider)} /></View>
      <Loading status={status} provider={signIn} retry={retry} style={{ minHeight: 140 }} />
    </View>
  );
}

/** A platform's songs of today: the desktop's hero with a fanned deck of their covers. */
function Daily({ provider, tracks, width, brand }: { provider: string; tracks: Track[]; width: number; brand: boolean }) {
  const first = tracks[0];
  const route = { type: 'Daily', provider } as const;
  return (
    <Pressable style={[styles.hero, { width }]} android_ripple={{ color: '#ffffff33', foreground: true }} onPressIn={() => prepare(first?.coverUrl)} onPress={() => nav.open(route)}>
      <Backdrop still style={StyleSheet.absoluteFill} pointerEvents="none" url={first?.coverUrl ?? null} active={false} />
      <View style={[StyleSheet.absoluteFill, { experimental_backgroundImage: 'linear-gradient(to right, rgba(0,0,0,0.34), rgba(0,0,0,0) 72%)' }]} />
      <View style={{ flex: 1, marginRight: 12 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
          {brand && <Icon name={brandIcon(provider)} size={13} color="#ffffffd1" />}
          <Text numberOfLines={1} style={{ flexShrink: 1, color: '#ffffffd1', fontSize: 13, fontWeight: '500' }}>{brand ? nameOf(provider) : native.today()}</Text>
        </View>
        <Text style={{ color: '#fff', fontSize: 24, lineHeight: 32, fontWeight: '700' }}>{t('daily')}</Text>
        {first && <Text numberOfLines={1} style={{ color: '#ffffffc7', fontSize: 13 }}>{`${first.name} — ${first.artists}`}</Text>}
        <PillButton filled icon="play" text={t('play_all')} color="#1a1a1a" background="#ffffff" style={{ alignSelf: 'flex-start', marginTop: 10 }} onPress={() => call('playWhenReady', route)} />
      </View>
      <View style={{ width: HERO + 36, height: HERO, justifyContent: 'center' }}>
        {/* The first is drawn last, on top. */}
        {tracks.slice(0, 3).map((track, at) => (
          <Pressable key={track.id} onPress={() => call('playTracks', tracks, at)} style={{ position: 'absolute', right: 18 * at, opacity: 1 - at * 0.17 }}>
            <Cover url={track.coverUrl} size={HERO * (1 - at * 0.085)} radius={10} />
          </Pressable>
        )).reverse()}
      </View>
    </Pressable>
  );
}

function Shortcut({ icon, text, onPress }: { icon: OwnIcon; text: string; onPress: () => void }) {
  const theme = useTheme();
  return <PillButton icon={icon} text={text} color={theme.foreground} background={theme.surface} style={{ flex: 1, height: 48 }} onPress={onPress} />;
}

export function Charts({ bottom }: { bottom: number }) {
  const { width } = useWindowDimensions();
  const charts = useCore('charts');
  const accounts = useCore('accounts');
  const platforms = charts?.platforms ?? [];
  const signIn = useSignInTo(charts?.provider);
  const [columns] = useState(() => Math.max(2, Math.floor((width - 32 + 12) / 116)));
  const tile = (width - 32 - 12 * (columns - 1)) / columns;
  return (
    <>
      <TopBar title={t('charts')} />
      {charts && platforms.length > 1 && (
        <Connected
          fill style={{ marginHorizontal: 16, marginBottom: 6 }} selected={charts.provider} onSelect={(key) => call('setChartSource', key)}
          choices={platforms.map((key) => ({ key, label: accounts?.find(({ provider }) => provider === key)?.name ?? key, icon: brandIcon(key) }))}
        />
      )}
      {charts?.status.type !== 'Ready' ? <Loading status={charts?.status} provider={signIn} retry={() => call('open', { type: 'Charts' })} /> : (
        <FlatList
          data={charts.charts} keyExtractor={({ id }) => id} numColumns={columns}
          columnWrapperStyle={{ gap: 12 }} contentContainerStyle={{ gap: 14, paddingHorizontal: 16, paddingTop: 8, paddingBottom: bottom }}
          renderItem={({ item }) => <Tile width={tile} title={item.title} cover={item.coverUrl} playCount={item.playCount} onPressIn={() => prepare(item.coverUrl)} onPress={() => nav.open(item.route, true)} />}
        />
      )}
    </>
  );
}

const styles = StyleSheet.create({
  hero: { height: 168, borderRadius: 28, overflow: 'hidden', borderWidth: 1, borderColor: '#ffffff1a', backgroundColor: '#161a21', flexDirection: 'row', alignItems: 'center', paddingHorizontal: 18 },
});
