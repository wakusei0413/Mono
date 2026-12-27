import { startTransition, useEffect, useState } from 'react';
import type { OwnIcon } from '../components/Primitives';
import { t } from '../i18n';
import type { Tab } from '../store/navStore';
import { whenIdle } from '../utils/idle';

export const TABS: { tab: Tab; icon: OwnIcon; filled: OwnIcon; label: string }[] = [
  { tab: 'Home', icon: 'house', filled: 'house_filled', label: t('home') },
  { tab: 'Search', icon: 'search', filled: 'search_filled', label: t('search') },
  { tab: 'Library', icon: 'library', filled: 'library_filled', label: t('library') },
  { tab: 'Mine', icon: 'user', filled: 'user_filled', label: t('mine') },
];

/** Made ahead of the first tap on them, as that shows what the core has already loaded; the search is light and asks the network. */
const AHEAD: Tab[] = ['Library', 'Mine'];
/** By then the home page stands (ms). */
const AHEAD_AFTER = 2500;

/** Mounts the heavy tabs one after the other while nothing else is going on, in parts that a touch interrupts. */
export function useTabsAhead(): Tab[] {
  const [ahead, setAhead] = useState(0);
  useEffect(() => {
    if (ahead >= AHEAD.length) return;
    return whenIdle(() => startTransition(() => setAhead(ahead + 1)), ahead === 0 ? AHEAD_AFTER : 500);
  }, [ahead]);
  return AHEAD.slice(0, ahead);
}
