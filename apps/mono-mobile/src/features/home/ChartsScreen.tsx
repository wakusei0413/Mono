import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useMemo } from 'react';
import { View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Tile } from '../../components/Cards';
import { brandIcon, Connected, Loading } from '../../components/Primitives';
import { BAR, TopBar } from '../../components/TopBar';
import { Stage, useArrival } from '../../hooks/useArrival';
import { useRefreshControl } from '../../hooks/useRefresh';
import { usePageRoom } from '../../hooks/useWide';
import { t } from '../../i18n';
import { core, prepareCoverForPage, useCoreStore, useSignInTo } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import type { Card } from '../../types/core';

const EMPTY_PLATFORMS: string[] = [];

export const ChartsScreen = memo(function ChartsScreen({ bottom }: { bottom: number }) {
  const { width } = usePageRoom();
  const { top } = useSafeAreaInsets();
  const arrived = useArrival() >= Stage.Rows;
  const charts = useCoreStore((s) => s.charts);
  const accounts = useCoreStore((s) => s.accounts);
  const platforms = charts?.platforms ?? EMPTY_PLATFORMS;
  const signIn = useSignInTo(charts?.provider);
  const refresh = useRefreshControl(top + BAR);

  const columns = Math.max(2, Math.floor((width - 32 + 12) / 116));
  const tile = (width - 32 - 12 * (columns - 1)) / columns;

  const choices = useMemo(
    () =>
      platforms.map((key) => ({
        key,
        label: accounts?.find(({ provider }) => provider === key)?.name ?? key,
        icon: brandIcon(key),
      })),
    [platforms, accounts],
  );

  const renderItem = useCallback(
    ({ item }: { item: Card }) => (
      <View style={{ paddingHorizontal: 6, paddingBottom: 14, alignItems: 'center' }}>
        <Tile
          width={tile}
          title={item.title}
          cover={item.coverUrl}
          playCount={item.playCount}
          onPressIn={() => prepareCoverForPage(item.coverUrl)}
          onPress={() => nav.open(item.route, true, item)}
        />
      </View>
    ),
    [tile],
  );

  const keyExtractor = useCallback((item: Card, at: number) => `${at}:${item.id}`, []);
  const contentContainerStyle = useMemo(
    () => ({ paddingHorizontal: 10, paddingTop: 8, paddingBottom: bottom }),
    [bottom],
  );

  return (
    <View style={{ flex: 1 }}>
      <TopBar title={t('charts')} />
      {charts && platforms.length > 1 && (
        <Connected
          fill
          style={{ marginHorizontal: 16, marginBottom: 6 }}
          selected={charts.provider}
          onSelect={(key) => core.setChartSource(key)}
          choices={choices}
        />
      )}
      {!arrived ? null : charts?.status.type !== 'Ready' ? (
        <Loading status={charts?.status} provider={signIn} retry={() => core.open({ type: 'Charts' })} />
      ) : (
        <FlashList
          key={`cols-${columns}`}
          data={charts.charts}
          drawDistance={600}
          keyExtractor={keyExtractor}
          numColumns={columns}
          refreshControl={refresh}
          contentContainerStyle={contentContainerStyle}
          renderItem={renderItem}
        />
      )}
    </View>
  );
});
