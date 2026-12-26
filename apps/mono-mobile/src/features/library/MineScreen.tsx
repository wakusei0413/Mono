import { memo, useEffect, useMemo, type ReactNode } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Actions, brandIcon, Cover, Icon, SectionTitle, Segment, Segments, TextButton, type IconName } from '../../components/Primitives';
import { BAR, barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { useRefreshControl } from '../../hooks/useRefresh';
import { t } from '../../i18n';
import { openSignIn } from '../../native/module';
import { useCoreStore, useSource } from '../../store/coreStore';
import { nav, subscribeTabReselect } from '../../store/navStore';
import { useTheme } from '../../theme';
import { HYBRID, LOCAL, type Account, type Library } from '../../types/core';
import { dots } from '../../utils/format';
import { showAccounts, showPlatforms } from '../accounts';
import { chooseFolders } from './FoldersSheet';

const EMPTY_ACCOUNTS: Account[] = [];
const EMPTY_LIBRARIES: Record<string, Library> = {};

/** Personal hub: profile card, quick entries, 2×2 library grid, accounts, and settings. */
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
  const multipleSignedIn = signedIn.length > 1;
  const localLiked = libraries[LOCAL]?.liked;
  const ready = !!local?.folders.length;
  const showBrands = signedInProviders.length > 1 || !!localLiked?.trackCount;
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
  const summarySubtitle = multipleSignedIn ? dots(...signedIn.map(({ name }) => name)) : undefined;

  const openProfile = () => {
    if (accounts.length > 1 || !primary?.user) showPlatforms();
    else if (primary.profiles.length) showAccounts(primary.provider);
    else openSignIn(primary.provider);
  };

  return (
    <View style={styles.screen}>
      <Scroll refreshControl={refresh} contentContainerStyle={{ paddingBottom: bottom }}>
        <LargeTitle />
        <View style={[styles.profileCard, { backgroundColor: theme.surface }]}>
          <Pressable onPress={openProfile} android_ripple={theme.ripple} style={styles.profileInner}>
            <Cover url={primary?.user?.avatarUrl} size={52} radius={26} />
            <View style={styles.profileText}>
              <Text numberOfLines={1} style={[styles.nickname, { color: theme.foreground }]}>
                {primary?.user?.nickname ?? t('not_signed_in')}
              </Text>
              {summarySubtitle && (
                <Text numberOfLines={1} style={[styles.profileSub, { color: theme.muted }]}>
                  {summarySubtitle}
                </Text>
              )}
            </View>
            {primary && (!primary.user || primary.expired) ? (
              <TextButton text={t('sign_in')} onPress={() => openSignIn(primary.provider)} />
            ) : (
              <Icon name="chevron_right" size={18} color={theme.muted} />
            )}
          </Pressable>
        </View>

        <Segments style={styles.shortcuts}>
          {signedInProviders.map((provider) => (
            <EntryRow
              key={provider}
              icon="heart_filled"
              color={theme.heart}
              text={t('liked')}
              brand={showBrands ? brandIcon(provider) : undefined}
              detail={countText(libraries[provider]?.liked?.trackCount)}
              onPress={() => nav.open({ type: 'Liked', provider })}
            />
          ))}
          {local && (
            <EntryRow
              icon="smartphone"
              color={theme.accent}
              text={t('local_music')}
              detail={local.scanning ? t('local_scanning') : ready ? countText(local.trackCount) : t('local_hint')}
              onPress={() => (ready ? nav.open(local.all) : chooseFolders())}
            />
          )}
          {!!localLiked?.trackCount && (
            <EntryRow
              icon="heart_filled"
              color={theme.heart}
              text={t('liked')}
              brand={showBrands ? brandIcon(LOCAL) : undefined}
              detail={countText(localLiked.trackCount)}
              onPress={() => nav.open({ type: 'Liked', provider: LOCAL })}
            />
          )}
          {ready && local && (
            <EntryRow
              icon="folder"
              color={theme.foreground}
              text={t('music_folders')}
              detail={t('folder_count', local.folders.length)}
              onPress={chooseFolders}
            />
          )}
          <EntryRow icon="clock" color={theme.foreground} text={t('recent')} onPress={() => nav.open({ type: 'Recent' })} />
        </Segments>

        <View style={styles.section}>
          <SectionTitle text={t('library')} />
        </View>
        <View style={styles.grid}>
          <View style={styles.gridRow}>
            <LibraryTile
              icon="list_music"
              color={theme.accent}
              label={t('created')}
              count={counts.created}
              onPress={() => nav.openLibraryTab(0)}
            />
            <LibraryTile
              icon="bookmark"
              color={theme.foreground}
              label={t('collected_tab')}
              count={counts.collected}
              onPress={() => nav.openLibraryTab(1)}
            />
          </View>
          <View style={styles.gridRow}>
            <LibraryTile
              icon="disc_3"
              color={theme.foreground}
              label={t('albums')}
              count={counts.albums}
              onPress={() => nav.openLibraryTab(2)}
            />
            <LibraryTile
              icon="mic_vocal"
              color={theme.foreground}
              label={t('artists')}
              count={counts.artists}
              onPress={() => nav.openLibraryTab(3)}
            />
          </View>
        </View>

        <Segments style={styles.footerGroup}>
          <EntryRow
            icon="users"
            color={theme.foreground}
            text={t('account')}
            detail={signedIn.length > 0 ? t('account_count', signedIn.length) : t('not_signed_in')}
            onPress={showPlatforms}
          />
          <EntryRow icon="settings_2" color={theme.foreground} text={t('settings')} onPress={() => nav.settings(true)} />
        </Segments>
      </Scroll>
      <View pointerEvents="box-none" style={barStyle}>
        <TopBar large back={false} y={y} title={t('mine')}>
          <Actions items={settingsAction} onPress={() => nav.settings(true)} />
        </TopBar>
      </View>
    </View>
  );
});

function LibraryTile({
  icon,
  color,
  label,
  count,
  onPress,
}: {
  icon: IconName;
  color: string;
  label: string;
  count: number;
  onPress: () => void;
}) {
  const theme = useTheme();
  return (
    <View style={[styles.tileOuter, { backgroundColor: theme.surface }]}>
      <Pressable onPress={onPress} android_ripple={theme.ripple} style={styles.tileInner}>
        <View style={styles.tileTop}>
          <Badge icon={icon} color={color} size={36} />
          <Text style={[styles.tileCount, { color: count > 0 ? theme.foreground : theme.muted }]}>{count}</Text>
        </View>
        <Text numberOfLines={1} style={[styles.tileLabel, { color: theme.foreground }]}>
          {label}
        </Text>
      </Pressable>
    </View>
  );
}

function Badge({ icon, color, size }: { icon: IconName; color: string; size: number }) {
  return (
    <View style={[styles.badge, { width: size, height: size, borderRadius: size / 2, backgroundColor: `${color}24` }]}>
      <Icon name={icon} size={size * 0.48} color={color} />
    </View>
  );
}

function EntryRow({
  icon,
  color,
  text,
  detail,
  brand,
  onPress,
}: {
  icon: IconName;
  color: string;
  text: string;
  detail?: ReactNode;
  brand?: IconName;
  onPress: () => void;
}) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <View style={styles.badgeWrap}>
        <Badge icon={icon} color={color} size={42} />
      </View>
      <View style={styles.entryBody}>
        <Text style={[styles.entryTitle, { color: theme.foreground }]}>{text}</Text>
        {(brand || detail) && (
          <View style={styles.detailRow}>
            {brand && <Icon name={brand} size={12} color={theme.muted} />}
            <Text style={[styles.detailText, { color: theme.muted }]}>{detail}</Text>
          </View>
        )}
      </View>
      <Icon name="chevron_right" size={18} color={theme.muted} />
    </Segment>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  profileCard: { marginHorizontal: 16, marginBottom: 12, borderRadius: 22, overflow: 'hidden' },
  profileInner: { flexDirection: 'row', alignItems: 'center', gap: 14, padding: 14 },
  profileText: { flex: 1, gap: 2 },
  nickname: { fontSize: 19, fontWeight: '700' },
  profileSub: { fontSize: 13 },
  shortcuts: { marginBottom: 6 },
  section: { paddingHorizontal: 16, marginTop: 10, marginBottom: 8 },
  grid: { paddingHorizontal: 16, gap: 10 },
  gridRow: { flexDirection: 'row', gap: 10 },
  tileOuter: { flex: 1, borderRadius: 18, overflow: 'hidden' },
  tileInner: { padding: 14, gap: 10 },
  tileTop: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' },
  tileCount: { fontSize: 20, fontWeight: '700', fontVariant: ['tabular-nums'] },
  tileLabel: { fontSize: 15, fontWeight: '600' },
  footerGroup: { marginTop: 14 },
  badge: { alignItems: 'center', justifyContent: 'center' },
  badgeWrap: { marginLeft: -8, marginRight: 12 },
  entryBody: { flex: 1 },
  entryTitle: { fontSize: 16 },
  detailRow: { flexDirection: 'row', alignItems: 'center', gap: 5 },
  detailText: { fontSize: 13 },
});
