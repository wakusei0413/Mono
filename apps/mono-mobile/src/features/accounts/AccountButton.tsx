import { useMemo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { Floating } from '../../components/Floating';
import { Menu } from '../../components/Sheet';
import { brandIcon, Cover, Press, TextButton } from '../../components/Primitives';
import { t } from '../../i18n';
import { useCoreStore, useSource } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import type { BarItem } from '../../components/topBarProps';
import type { Account } from '../../types/core';
import { showPlatforms } from './AccountSheets';

const useSignedIn = () => useCoreStore(useShallow((s) => s.accounts?.filter(({ user, expired }) => user && !expired) ?? []));

const menuOf = (signedIn: Account[]) => ({
  title: signedIn.map(({ name, user }) => `${name} · ${user!.nickname}`).join('\n'),
  groups: [
    [
      { icon: 'users' as const, text: t('account'), run: showPlatforms },
      { icon: 'settings_2' as const, text: t('settings'), run: () => nav.settings(true) },
    ],
  ],
});

/** The same as a button of the system's bar. */
export function useAccountItems(): BarItem[] {
  const signedIn = useSignedIn();
  return useMemo(
    () => [{ icon: 'user', label: t('account'), ...(signedIn.length ? { menu: menuOf(signedIn) } : { onPress: showPlatforms }) }],
    [signedIn],
  );
}

/** "Sign in", or the avatar with a small account menu. */
export function AccountButton() {
  const source = useSource();
  const signedIn = useSignedIn();
  const account = source?.user && !source.expired ? source : signedIn[0];
  if (!account?.user) return <TextButton text={t('sign_in')} onPress={showPlatforms} />;
  const { user } = account;
  return (
    <Menu {...menuOf(signedIn)}>
      {(open) => (
        <Press
          onPress={open}
          label={t('account')}
          style={{ width: 48, height: 48, borderRadius: 24 }}
        >
          <Floating radius={24} />
          <Cover url={user.avatarUrl} size={32} radius={16} />
        </Press>
      )}
    </Menu>
  );
}

export { brandIcon };
