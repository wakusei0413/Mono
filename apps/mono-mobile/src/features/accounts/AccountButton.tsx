import { useShallow } from 'zustand/react/shallow';
import { Menu } from '../../components/Sheet';
import { brandIcon, Cover, Press, TextButton } from '../../components/Primitives';
import { t } from '../../i18n';
import { useCoreStore, useSource } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { LIFT, useTheme } from '../../theme';
import { showPlatforms } from './AccountSheets';

/** "Sign in", or the avatar with a small account menu. */
export function AccountButton() {
  const theme = useTheme();
  const source = useSource();
  const signedIn = useCoreStore(
    useShallow((s) => s.accounts?.filter(({ user, expired }) => user && !expired) ?? []),
  );
  const account = source?.user && !source.expired ? source : signedIn[0];
  if (!account?.user) return <TextButton text={t('sign_in')} onPress={showPlatforms} />;
  const { user } = account;
  return (
    <Menu
      title={signedIn.map(({ name, user: u }) => `${name} · ${u!.nickname}`).join('\n')}
      groups={[
        [
          { icon: 'users', text: t('account'), run: showPlatforms },
          { icon: 'settings_2', text: t('settings'), run: () => nav.settings(true) },
        ],
      ]}
    >
      {(open) => (
        <Press
          onPress={open}
          label={t('account')}
          style={{ width: 48, height: 48, borderRadius: 24, backgroundColor: theme.raised, boxShadow: LIFT }}
        >
          <Cover url={user.avatarUrl} size={32} radius={16} />
        </Press>
      )}
    </Menu>
  );
}

export { brandIcon };
