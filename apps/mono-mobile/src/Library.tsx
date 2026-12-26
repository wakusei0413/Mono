import { FlashList, type FlashListRef } from '@shopify/flash-list';
import { memo, useEffect, useRef, useState, type ReactNode } from 'react';
import { Linking, PermissionsAndroid, Platform, Pressable, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { showAccounts, SourceFilter, useSource } from './accounts';
import { call, current, HYBRID, LOCAL, native, providerOf, useCore, type Card } from './core';
import { CardRow, CoverPair, paired, type Pair } from './Items';
import { nav } from './nav';
import { Sheet, SheetScroll } from './Sheet';
import { useSwipeTabs } from './SwipeTabs';
import { t } from './text';
import { useTheme } from './theme';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from './TopBar';
import { newPlaylist } from './TrackMenu';
import { Actions, brandIcon, Connected, Cover, Icon, IconButton, MenuRow, Segment, Segments, Spinner, TextButton, Toggle, useRefresh, type IconName } from './widgets';

const cardBrand = (card: Card) => brandIcon(providerOf(card.route) ?? HYBRID);

/** Everything the user keeps, of every platform or of one. */
export const Library = memo(function Library({ bottom }: { bottom: number }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const accounts = useCore('accounts') ?? [];
  const libraries = useCore('libraries') ?? {};
  const local = useCore('local');
  const source = useSource();
  const refresh = useRefresh(top + BAR);
  const { y, Scroll } = useCollapse('tab');
  /** `null` shows all of them together. */
  const [filter, setFilter] = useState<string | null>(null);
  const [picked, setPicked] = useState<number | null>(null);
  const mixed = filter === null;
  const phone = filter === LOCAL;
  const account = phone ? undefined : accounts.find(({ provider }) => provider === filter) ?? source;
  const signedIn = accounts.filter(({ user }) => user);
  const shown = mixed ? [...signedIn.map(({ provider }) => provider), LOCAL] : [filter];
  const all = (mixed ? [HYBRID, ...shown] : shown).flatMap((provider) => libraries[provider] ?? []);
  const groups = [
    { label: t('created'), cards: all.flatMap(({ created }) => created) },
    { label: t('collected_tab'), cards: all.flatMap(({ collected }) => collected) },
    { label: t('albums'), cards: all.flatMap(({ albums }) => albums) },
    { label: t('artists'), cards: all.flatMap(({ artists }) => artists) },
  ];
  // Most people collect more playlists than they make.
  const tab = picked ?? (!groups[0].cards.length && groups[1].cards.length ? 1 : 0);
  const list = useRef<FlashListRef<Card | Pair>>(null);
  const rowsOf = (at: number): (Card | Pair)[] => (at === 2 ? paired(groups[at].cards) : groups[at].cards);
  const brandOf = mixed ? cardBrand : undefined;
  const keyOf = (item: Card | Pair) => { const card = 'pair' in item ? item.pair[0] : item; return `${providerOf(card.route)} ${card.id}`; };
  const draw = (item: Card | Pair) => ('pair' in item ? <CoverPair pair={item.pair} brandOf={brandOf} /> : <CardRow card={item} brand={brandOf?.(item)} />);
  const nothing = <Text style={{ color: theme.muted, fontSize: 14, padding: 24, paddingBottom: 200 }}>{t('nothing_here')}</Text>;
  const rows = rowsOf(tab);
  const { row, around, tap, selected, panels, measure, filler } = useSwipeTabs({
    current: tab, count: groups.length, y, onChange: setPicked, scrollTo: (offset) => list.current?.scrollToOffset({ offset, animated: false }),
    panel: (at, most) => (groups[at].cards.length ? rowsOf(at).slice(0, at === 2 ? most / 3 : most).map((item, place) => <View key={`${place} ${keyOf(item)}`}>{draw(item)}</View>) : nothing),
  });
  const count = (songs?: number) => (songs === undefined ? undefined : t('track_count', songs));
  const ready = !!local?.folders.length;
  const localLiked = libraries[LOCAL]?.liked;
  const header = (
    <View>
      <LargeTitle />
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 14, paddingLeft: 16, paddingRight: 4, paddingBottom: 12 }}>
        <Pressable disabled={!account?.profiles.length} onPress={() => account && showAccounts(account.provider)} style={{ flex: 1, flexDirection: 'row', alignItems: 'center', gap: 14 }}>
          {phone ? <Badge icon="smartphone" color={theme.foreground} size={50} /> : <Cover url={account?.user?.avatarUrl} size={50} radius={25} />}
          <Text numberOfLines={1} style={{ flex: 1, color: theme.foreground, fontSize: 19, fontWeight: '700' }}>
            {phone ? t('local_music') : account?.user?.nickname ?? t('not_signed_in')}
          </Text>
        </Pressable>
        {account && (!account.user || account.expired) && <TextButton text={t('sign_in')} onPress={() => native.signIn(account.provider)} />}
      </View>
      <SourceFilter selected={filter} onSelect={(key) => { setFilter(key); setPicked(null); }} style={{ marginBottom: 8 }} />
      <Segments style={{ marginBottom: 6 }}>
        {shown.filter((provider) => provider !== LOCAL).map((provider) => (
          <EntryRow
            key={provider} icon="heart_filled" color={theme.heart} text={t('liked')} brand={mixed ? brandIcon(provider) : undefined}
            detail={count(libraries[provider]?.liked?.trackCount)} onPress={() => nav.open({ type: 'Liked', provider })}
          />
        ))}
        {local && shown.includes(LOCAL) && (
          <EntryRow
            icon="smartphone" color={theme.accent} text={t('local_music')}
            detail={local.scanning ? t('local_scanning') : ready ? count(local.trackCount) : t('local_hint')} onPress={() => (ready ? nav.open(local.all) : chooseFolders())}
          />
        )}
        {phone && !!localLiked?.trackCount && (
          <EntryRow icon="heart_filled" color={theme.heart} text={t('liked')} detail={count(localLiked.trackCount)} onPress={() => nav.open({ type: 'Liked', provider: LOCAL })} />
        )}
        {phone && ready && <EntryRow icon="folder" color={theme.foreground} text={t('music_folders')} detail={t('folder_count', local.folders.length)} onPress={chooseFolders} />}
        {!phone && <EntryRow icon="clock" color={theme.foreground} text={t('recent')} onPress={() => nav.open({ type: 'Recent' })} />}
      </Segments>
      <View onLayout={(e) => measure(e.nativeEvent.layout, top + BAR)} style={{ flexDirection: 'row', alignItems: 'center', paddingRight: tab === 0 ? 4 : 16 }}>
        <View style={{ flex: 1, paddingLeft: 16, paddingVertical: 7 }}>
          <Connected fill choices={groups.map(({ label }, key) => ({ key, label }))} selected={selected} onSelect={tap} />
        </View>
        {tab === 0 && (phone || mixed || account?.user) && (
          <IconButton
            name="plus" label={t('new_playlist')}
            onPress={() => newPlaylist(mixed ? [HYBRID, ...shown] : shown)}
          />
        )}
      </View>
    </View>
  );
  return (
    <View style={{ flex: 1 }}>
    {around(<FlashList
      renderScrollComponent={Scroll} ref={list} data={rows} refreshControl={refresh} getItemType={(item) => ('pair' in item ? 'pair' : 'card')}
      keyExtractor={(item) => `${tab} ${keyOf(item)}`} ListFooterComponent={filler(tab === 2 ? rows.length * 3.5 : rows.length)} maintainVisibleContentPosition={{ disabled: true }}
      ListHeaderComponent={header} contentContainerStyle={{ paddingBottom: bottom }}
      ListEmptyComponent={row(nothing)}
      renderItem={({ item }) => row(draw(item))}
    />)}
      {panels}
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large back={false} y={y} title={t('library')}>
          <Actions items={[{ icon: 'settings_2', label: t('settings') }]} onPress={() => nav.settings(true)} />
        </TopBar>
      </View>
    </View>
  );
});

function Badge({ icon, color, size }: { icon: IconName; color: string; size: number }) {
  return <View style={{ width: size, height: size, borderRadius: size / 2, backgroundColor: `${color}24`, alignItems: 'center', justifyContent: 'center' }}><Icon name={icon} size={size * 0.48} color={color} /></View>;
}

function EntryRow({ icon, color, text, detail, brand, onPress }: { icon: IconName; color: string; text: string; detail?: ReactNode; brand?: IconName; onPress: () => void }) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <View style={{ marginLeft: -8, marginRight: 12 }}><Badge icon={icon} color={color} size={42} /></View>
      <View style={{ flex: 1 }}>
        <Text style={{ color: theme.foreground, fontSize: 16 }}>{text}</Text>
        {(brand || detail) && (
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
            {brand && <Icon name={brand} size={12} color={theme.muted} />}
            <Text style={{ color: theme.muted, fontSize: 13 }}>{detail}</Text>
          </View>
        )}
      </View>
      <Icon name="chevron_right" size={18} color={theme.muted} />
    </Segment>
  );
}

/** Asks for the music on the phone if needed. The first time every folder with music joins the library. */
async function chooseFolders() {
  const { READ_MEDIA_AUDIO, READ_EXTERNAL_STORAGE } = PermissionsAndroid.PERMISSIONS;
  const answer = await PermissionsAndroid.request(Number(Platform.Version) >= 33 ? READ_MEDIA_AUDIO : READ_EXTERNAL_STORAGE);
  // Refused for good: only the system's page can change that.
  if (answer === PermissionsAndroid.RESULTS.NEVER_ASK_AGAIN) return void Linking.openSettings();
  if (answer !== PermissionsAndroid.RESULTS.GRANTED) return;
  if (!current('local')?.folders.length) {
    const found = await native.musicFolders();
    if (found.length) call('setLocalFolders', found.map(({ path }) => path));
  }
  nav.present((closed) => <Folders closed={closed} />);
}

/** Which folders of the phone belong to the library. */
function Folders({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const local = useCore('local');
  const chosen = local?.folders ?? [];
  const [found, setFound] = useState<{ path: string; songs: number }[] | null>(null);
  useEffect(() => { native.musicFolders().then(setFound); }, []);
  const gone = chosen.filter((path) => !found?.some((folder) => folder.path === path)).map((path) => ({ path, songs: 0 }));
  const folders = found && [...found, ...gone];
  return (
    <Sheet title={t('music_folders')} onClosed={closed}>
      <SheetScroll>
        {!folders ? <Spinner size={28} style={{ padding: 24 }} /> : !folders.length ? (
          <Text style={{ color: theme.muted, fontSize: 14, paddingHorizontal: 24, paddingVertical: 8 }}>{t('no_music_found')}</Text>
        ) : (
          <Segments>
            {folders.map(({ path, songs }) => (
              <Toggle
                key={path} title={path.split('/').at(-1) ?? path} detail={t('folder_detail', songs, path.replace('/storage/emulated/0', ''))} on={chosen.includes(path)}
                onChange={(on) => call('setLocalFolders', on ? [...chosen, path] : chosen.filter((other) => other !== path))}
              />
            ))}
          </Segments>
        )}
        {chosen.length > 0 && (
          <>
            <Segments>
              <MenuRow icon="refresh_cw" text={t(local?.scanning ? 'local_scanning' : 'local_rescan')} onPress={() => call('rescanLocal')} />
              <MenuRow icon="audio_lines" text={t('scan_loudness')} onPress={() => call('scanLoudness')} />
            </Segments>
            <Text style={{ color: theme.muted, fontSize: 13, marginHorizontal: 24 }}>{t('scan_loudness_hint')}</Text>
          </>
        )}
      </SheetScroll>
    </Sheet>
  );
}
