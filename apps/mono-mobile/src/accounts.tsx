import { ScrollView, StyleSheet, Text, View, type StyleProp, type ViewStyle } from 'react-native';
import { call, LOCAL, native, useCore, type Account } from './core';
import { nav } from './nav';
import { confirm, Menu, Sheet, SheetScroll, useClose } from './Sheet';
import { t } from './text';
import { LIFT, useTheme } from './theme';
import { brandIcon, Connected, Cover, IconButton, MenuRow, Press, Segment, Segments, TextButton } from './widgets';

export const useSource = () => {
  const key = useCore('source');
  return useCore('accounts')?.find(({ provider }) => provider === key);
};

/** The platform to sign in to after a failure on `provider`'s page, if that is what is missing. */
export const useSignInTo = (provider?: string | null) => {
  const lead = useCore('source');
  const account = useCore('accounts')?.find((account) => account.provider === (provider ?? lead));
  return account && (!account.user || account.expired) ? account.provider : null;
};

export const showAccounts = (provider: string) =>
  nav.present((closed) => <Accounts provider={provider} closed={closed} />);

const showPlatforms = () => nav.present((closed) => <Platforms closed={closed} />);

/** Signing in again takes a while, so ask first. */
const signOut = (account: Account, id: string) => confirm({
  title: t('sign_out_title', account.name), detail: t('sign_out_detail'), action: t('sign_out'),
  run: () => call('removeProfile', account.provider, id),
});

/** "Sign in", or the avatar with a small account menu. */
export function AccountButton() {
  const theme = useTheme();
  const source = useSource();
  const signedIn = useCore('accounts')?.filter(({ user, expired }) => user && !expired) ?? [];
  const account = source?.user && !source.expired ? source : signedIn[0];
  if (!account?.user) return <TextButton text={t('sign_in')} onPress={showPlatforms} />;
  const { user } = account;
  return (
    <Menu
      title={signedIn.map(({ name, user }) => `${name} · ${user!.nickname}`).join('\n')}
      groups={[[
        { icon: 'users', text: t('account'), run: showPlatforms },
        { icon: 'settings_2', text: t('settings'), run: () => nav.settings(true) },
      ]]}
    >
      {(open) => <Press onPress={open} label={t('account')} style={{ width: 48, height: 48, borderRadius: 24, backgroundColor: theme.raised, boxShadow: LIFT }}><Cover url={user.avatarUrl} size={32} radius={16} /></Press>}
    </Menu>
  );
}

/** Every platform and who is signed in to it. */
function Platforms({ closed }: { closed: () => void }) {
  return <Sheet title={t('account')} onClosed={closed}><PlatformList /></Sheet>;
}

function PlatformList() {
  const accounts = useCore('accounts') ?? [];
  const close = useClose();
  return (
    <SheetScroll>
      <Segments>
        {accounts.map((account) => {
          const user = account.expired ? null : account.user;
          return (
            <MenuRow
              key={account.provider} icon={brandIcon(account.provider)} text={user ? `${account.name} · ${user.nickname}` : `${account.name} · ${t('sign_in')}`}
              onPress={() => {
                close();
                if (account.profiles.length) showAccounts(account.provider);
                else native.signIn(account.provider);
              }}
            />
          );
        })}
      </Segments>
    </SheetScroll>
  );
}

/** The accounts saved for a platform: tap one to use it. */
function Accounts({ provider, closed }: { provider: string; closed: () => void }) {
  const account = useCore('accounts')?.find((account) => account.provider === provider);
  return account ? <Sheet title={t('accounts_of', account.name)} onClosed={closed}><Profiles account={account} /></Sheet> : null;
}

function Profiles({ account }: { account: Account }) {
  const theme = useTheme();
  const close = useClose();
  return (
    <SheetScroll>
      {account.profiles.length > 0 && (
        <Segments>
          {account.profiles.map(({ id, nickname, avatarUrl, active }) => {
            const stale = active && account.expired;
            return (
              <Segment
                key={id}
                onPress={() => {
                  if (stale) native.signIn(account.provider);
                  else if (!active) call('switchProfile', account.provider, id);
                  close();
                }}
              >
                <Cover url={avatarUrl} size={40} radius={20} style={{ marginLeft: -4 }} />
                <View style={{ flex: 1, marginLeft: 12 }}>
                  <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16 }}>{nickname}</Text>
                  {active && <Text style={{ color: stale ? '#f2495c' : theme.accent, fontSize: 13 }}>{t(stale ? 'session_expired' : 'account_in_use')}</Text>}
                </View>
                <IconButton name="log_out" label={t('sign_out')} onPress={() => signOut(account, id)} icon={19} color={theme.muted} style={{ marginRight: -16 }} />
              </Segment>
            );
          })}
        </Segments>
      )}
      <Segments>
        <MenuRow icon="plus" text={t(account.profiles.length ? 'add_account' : 'sign_in')} onPress={() => { native.signIn(account.provider); close(); }} />
      </Segments>
    </SheetScroll>
  );
}

/** Every platform together, one of them, or the music on the phone. `null` is all. */
export function SourceFilter({ selected, onSelect, style }: { selected: string | null; onSelect: (key: string | null) => void; style?: StyleProp<ViewStyle> }) {
  const accounts = useCore('accounts') ?? [];
  return (
    <ScrollView horizontal showsHorizontalScrollIndicator={false} keyboardShouldPersistTaps="handled" style={[{ flexGrow: 0 }, style]} contentContainerStyle={styles.filter}>
      <Connected
        selected={selected} onSelect={onSelect}
        choices={[
          { key: null, label: t('all_sources') },
          ...accounts.map(({ provider, name }) => ({ key: provider, label: name, icon: brandIcon(provider) })),
          { key: LOCAL, label: t('local_short'), icon: brandIcon(LOCAL) },
        ]}
      />
    </ScrollView>
  );
}

const styles = StyleSheet.create({ filter: { paddingHorizontal: 16 } });
