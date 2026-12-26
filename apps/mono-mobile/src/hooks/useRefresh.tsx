import { useEffect, useState } from 'react';
import { RefreshControl } from 'react-native';
import { core } from '../store/coreStore';
import { useTheme } from '../theme';

/** Pull down to load the current page again. */
export function useRefreshControl(offset: number, onRefresh?: () => void) {
  const theme = useTheme();
  const [refreshing, setRefreshing] = useState(false);
  // The pages that reload in the background do not tell when they are done.
  useEffect(() => {
    if (!refreshing) return;
    const timer = setTimeout(() => setRefreshing(false), 900);
    return () => clearTimeout(timer);
  }, [refreshing]);
  return (
    <RefreshControl
      refreshing={refreshing}
      progressViewOffset={offset}
      colors={[theme.accent]}
      progressBackgroundColor={theme.elevated}
      onRefresh={() => {
        setRefreshing(true);
        if (onRefresh) onRefresh();
        else core.refresh();
      }}
    />
  );
}
