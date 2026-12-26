import { useEffect } from 'react';
import { Text, View } from 'react-native';
import { brandIcon, Cover, IconButton, MenuRow, Segment, Segments } from '../../components/Primitives';
import { confirm, Sheet, SheetScroll, useClose } from '../../components/Sheet';
import { t } from '../../i18n';
import { openSignIn } from '../../native/module';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { Account } from '../../types/core';

export const showAccounts = (provider: string) =>
  nav.present((closed) => <AccountsSheet provider={provider} closed={closed} />);

export const showPlatforms = () => nav.present((closed) => <PlatformsSheet closed={closed} />);

/** Signing in again takes a while, so ask first. */
const confirmSignOut = (account: Account, id: string) =>
  confirm({
    title: t('sign_out_title', account.name),
    detail: t('sign_out_detail'),
    action: t('sign_out'),
    run: () => core.removeProfile(account.provider, id),
  });

/** Every platform and who is signed in to it. */
function PlatformsSheet({ closed }: { closed: () => void }) {
  return (
    <Sheet title={t('account')} onClosed={closed}>
      <PlatformList />
    </Sheet>
  );
}

function PlatformList() {
  const accounts = useCoreStore((s) => s.accounts) ?? [];
  const close = useClose();
  return (
    <SheetScroll>
      <Segments>
        {accounts.map((account) => {
          const user = account.expired ? null : account.user;
          return (
            <MenuRow
              key={account.provider}
              icon={brandIcon(account.provider)}
              text={user ? `${account.name} · ${user.nickname}` : `${account.name} · ${t('sign_in')}`}
              onPress={() => {
                close();
                if (account.profiles.length) showAccounts(account.provider);
                else openSignIn(account.provider);
              }}
            />
          );
        })}
      </Segments>
    </SheetScroll>
  );
}

/** The accounts saved for a platform: tap one to use it. Auto-closes if the account vanishes. */
function AccountsSheet({ provider, closed }: { provider: string; closed: () => void }) {
  const account = useCoreStore((s) => s.accounts?.find((a) => a.provider === provider));
  useEffect(() => {
    if (!account) closed();
  }, [account, closed]);
  if (!account) return null;
  return (
    <Sheet title={t('accounts_of', account.name)} onClosed={closed}>
      <Profiles account={account} />
    </Sheet>
  );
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
                  if (stale) openSignIn(account.provider);
                  else if (!active) core.switchProfile(account.provider, id);
                  close();
                }}
              >
                <Cover url={avatarUrl} size={40} radius={20} style={{ marginLeft: -4 }} />
                <View style={{ flex: 1, marginLeft: 12 }}>
                  <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16 }}>
                    {nickname}
                  </Text>
                  {active && (
                    <Text style={{ color: stale ? '#f2495c' : theme.accent, fontSize: 13 }}>
                      {t(stale ? 'session_expired' : 'account_in_use')}
                    </Text>
                  )}
                </View>
                <IconButton
                  name="log_out"
                  label={t('sign_out')}
                  onPress={() => confirmSignOut(account, id)}
                  icon={19}
                  color={theme.muted}
                  style={{ marginRight: -16 }}
                />
              </Segment>
            );
          })}
        </Segments>
      )}
      <Segments>
        <MenuRow
          icon="plus"
          text={t(account.profiles.length ? 'add_account' : 'sign_in')}
          onPress={() => {
            openSignIn(account.provider);
            close();
          }}
        />
      </Segments>
    </SheetScroll>
  );
}
