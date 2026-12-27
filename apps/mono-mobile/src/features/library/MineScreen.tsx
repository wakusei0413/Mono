import { memo, useEffect, useMemo } from 'react';
import { Pressable, ScrollView, StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Tile } from '../../components/Cards';
import { Actions, brandIcon, Cover, Icon, Press, SectionTitle, Segment, Segments, TextButton, type IconName } from '../../components/Primitives';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { useRefreshControl } from '../../hooks/useRefresh';
import { useMargin } from '../../hooks/useWide';
import { t } from '../../i18n';
import { openSignIn } from '../../native/module';
import { prepareCoverForPage, useCoreStore, useSource } from '../../store/coreStore';
import { nav, subscribeTabReselect } from '../../store/navStore';
import { useTheme } from '../../theme';
import { tuning } from '../../tuning';
import { HYBRID, LOCAL, type Account, type Library } from '../../types/core';
import { dots } from '../../utils/format';
import { showPlatforms } from '../accounts';
import { chooseFolders } from './FoldersSheet';

const EMPTY_ACCOUNTS: Account[] = [];
const EMPTY_LIBRARIES: Record<string, Library> = {};

const GAP = 12;
/** So many liked lists share the width; more of them run off the edge of the screen. */
const ABREAST = 3;

/** Personal hub: who is signed in, the liked songs of every platform, the library in numbers, and what is on this phone. */
export const MineScreen = memo(function MineScreen({ bottom }: { bottom: number }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const accounts = useCoreStore((s) => s.accounts) ?? EMPTY_ACCOUNTS;
  const libraries = useCoreStore((s) => s.libraries) ?? EMPTY_LIBRARIES;
  const local = useCoreStore((s) => s.local);
  const source = useSource();
  const refresh = useRefreshControl(top + BAR);
  const { y, Scroll, scrollToTop } = useCollapse('tab');

  useEffect(() => subscribeTabReselect('Mine', scrollToTop), [scrollToTop]);

  const signedIn = useMemo(() => accounts.filter(({ user }) => user), [accounts]);
  const signedInProviders = useMemo(() => signedIn.map(({ provider }) => provider), [signedIn]);
  const primary = signedIn[0] ?? source ?? accounts[0];
  const ready = !!local?.folders.length;
  const { width } = useWindowDimensions();
  const margin = useMargin();
  const settingsAction = useMemo(() => [{ icon: 'settings_2' as const, label: t('settings') }], []);

  const counts = useMemo(() => {
    const all = [HYBRID, ...signedInProviders, LOCAL].flatMap((provider) => libraries[provider] ?? []);
    return {
      created: all.reduce((sum, entry) => sum + entry.created.length, 0),
      collected: all.reduce((sum, entry) => sum + entry.collected.length, 0),
      albums: all.reduce((sum, entry) => sum + entry.albums.length, 0),
      artists: all.reduce((sum, entry) => sum + entry.artists.length, 0),
    };
  }, [signedInProviders, libraries]);

  const countText = (songs?: number) => (songs === undefined ? undefined : t('track_count', songs));
  const platforms = dots(...signedIn.map(({ name }) => name));
  const liked = useMemo(
    () => [
      ...signedIn.map(({ provider, name }) => ({ provider, name, card: libraries[provider]?.liked })),
      ...(libraries[LOCAL]?.liked?.trackCount ? [{ provider: LOCAL, name: t('local_music'), card: libraries[LOCAL].liked }] : []),
    ],
    [signedIn, libraries],
  );
  const likedWidth = liked.length > ABREAST ? 124 : (width - 2 * margin - 32 - GAP * (ABREAST - 1)) / ABREAST;

  return (
    <View style={styles.screen}>
      <Scroll refreshControl={refresh} contentContainerStyle={{ paddingHorizontal: margin, paddingBottom: bottom }}>
        <LargeTitle />
        <Press onPress={showPlatforms} label={t('account')} depth={tuning.pressWide} style={styles.profile}>
          <View style={styles.avatar}>
            <Cover url={primary?.user?.avatarUrl} size={60} radius={30} />
            {!primary?.user?.avatarUrl && (
              <View style={styles.nobody}>
                <Icon name="user" size={26} color={theme.muted} />
              </View>
            )}
          </View>
          <View style={styles.profileText}>
            <Text numberOfLines={1} style={[styles.nickname, { color: theme.foreground }]}>
              {primary?.user?.nickname ?? t('not_signed_in')}
            </Text>
            {!!platforms && (
              <Text numberOfLines={1} style={[styles.profileSub, { color: theme.muted }]}>
                {platforms}
              </Text>
            )}
          </View>
          {primary && (!primary.user || primary.expired) ? (
            <TextButton text={t('sign_in')} onPress={() => openSignIn(primary.provider)} />
          ) : (
            <Icon name="chevron_right" size={18} color={theme.muted} />
          )}
        </Press>

        {liked.length > 1 && (
          <>
            <View style={styles.section}>
              <SectionTitle text={t('liked')} />
            </View>
            <ScrollView
              horizontal
              nestedScrollEnabled
              scrollEnabled={liked.length > ABREAST}
              showsHorizontalScrollIndicator={false}
              contentContainerStyle={styles.liked}
            >
              {liked.map(({ provider, name, card }) => (
                <Tile
                  key={provider}
                  width={likedWidth}
                  title={name}
                  detail={countText(card?.trackCount) ?? ''}
                  cover={card?.coverUrl ?? null}
                  blank="heart_filled"
                  brand={brandIcon(provider)}
                  onPressIn={() => prepareCoverForPage(card?.coverUrl)}
                  onPress={() => nav.open({ type: 'Liked', provider })}
                />
              ))}
            </ScrollView>
          </>
        )}

        <View style={styles.section}>
          <SectionTitle text={t('library')} />
        </View>
        <View style={[styles.counts, { backgroundColor: theme.surface }]}>
          <Count label={t('created')} count={counts.created} tab={0} />
          <Count label={t('collected_tab')} count={counts.collected} tab={1} />
          <Count label={t('albums')} count={counts.albums} tab={2} />
          <Count label={t('artists')} count={counts.artists} tab={3} />
        </View>

        <Segments style={styles.entries}>
          {liked.length === 1 && (
            <EntryRow
              icon="heart_filled"
              color={theme.heart}
              text={t('liked')}
              detail={countText(liked[0].card?.trackCount)}
              onPress={() => nav.open({ type: 'Liked', provider: liked[0].provider })}
            />
          )}
          <EntryRow icon="clock" text={t('recent')} onPress={() => nav.open({ type: 'Recent' })} />
          {local && (
            <EntryRow
              icon="smartphone"
              text={t('local_music')}
              detail={local.scanning ? t('local_scanning') : ready ? countText(local.trackCount) : t('local_hint')}
              onPress={() => (ready ? nav.open(local.all) : chooseFolders())}
            />
          )}
          {ready && local && (
            <EntryRow icon="folder" text={t('music_folders')} detail={t('folder_count', local.folders.length)} onPress={chooseFolders} />
          )}
        </Segments>
      </Scroll>
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large margin={margin} back={false} y={y} title={t('mine')}>
          <Actions items={settingsAction} onPress={() => nav.settings(true)} />
        </TopBar>
      </View>
    </View>
  );
});

/** How much there is of one kind; opens it in the library. */
function Count({ label, count, tab }: { label: string; count: number; tab: number }) {
  const theme = useTheme();
  return (
    <Pressable
      onPress={() => nav.openLibraryTab(tab)}
      android_ripple={theme.ripple}
      accessibilityRole="button"
      accessibilityLabel={`${label} ${count}`}
      style={styles.count}
    >
      <Text numberOfLines={1} style={[styles.number, { color: count > 0 ? theme.foreground : theme.muted }]}>
        {count}
      </Text>
      <Text numberOfLines={1} style={[styles.label, { color: theme.muted }]}>
        {label}
      </Text>
    </Pressable>
  );
}

function EntryRow({ icon, color, text, detail, onPress }: { icon: IconName; color?: string; text: string; detail?: string; onPress: () => void }) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <Icon name={icon} size={21} color={color ?? theme.foreground} />
      <Text numberOfLines={1} style={[styles.entryTitle, { color: theme.foreground }]}>
        {text}
      </Text>
      <Text numberOfLines={1} style={[styles.detail, { color: theme.muted }]}>
        {detail}
      </Text>
      <Icon name="chevron_right" size={18} color={theme.muted} />
    </Segment>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  profile: { flexDirection: 'row', gap: 16, paddingLeft: 20, paddingRight: 24, paddingVertical: 6 },
  avatar: { width: 60, height: 60 },
  nobody: { ...StyleSheet.absoluteFill, alignItems: 'center', justifyContent: 'center' },
  profileText: { flex: 1, gap: 3 },
  nickname: { fontSize: 21, fontWeight: '700' },
  profileSub: { fontSize: 13 },
  section: { paddingHorizontal: 16, marginTop: 18, marginBottom: 12 },
  liked: { paddingHorizontal: 16, gap: GAP },
  counts: { flexDirection: 'row', marginHorizontal: 16, borderRadius: 20, overflow: 'hidden' },
  count: { flex: 1, alignItems: 'center', gap: 2, paddingVertical: 14 },
  number: { fontSize: 20, fontWeight: '700', fontVariant: ['tabular-nums'] },
  label: { fontSize: 13 },
  entries: { marginTop: 16 },
  entryTitle: { marginLeft: 16, marginRight: 12, fontSize: 16 },
  detail: { flex: 1, marginRight: 6, fontSize: 13, textAlign: 'right' },
});
