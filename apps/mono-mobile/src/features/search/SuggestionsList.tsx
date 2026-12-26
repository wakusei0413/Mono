import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useEffect, useMemo } from 'react';
import { Pressable, Text, View, type ScrollViewProps } from 'react-native';
import { SectionTitle, Icon } from '../../components/Primitives';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { useTheme } from '../../theme';

/** Hot searches, or completions of what is being typed. */
export const SuggestionsList = memo(function SuggestionsList({
  query,
  bottom,
  onPick,
  head,
  Scroll,
}: {
  query: string;
  bottom: number;
  onPick: (text: string) => void;
  head: number;
  Scroll: (props: ScrollViewProps) => React.JSX.Element;
}) {
  const theme = useTheme();
  const typed = query.trim();
  const suggestions = useCoreStore((s) => s.suggestions);

  useEffect(() => {
    const timer = setTimeout(() => core.suggest(typed), typed ? 180 : 0);
    return () => clearTimeout(timer);
  }, [typed]);

  const hot = !typed && suggestions?.keyword === '';
  // Until the answer to the last letter arrives the previous one stays.
  const items = useMemo(() => (!typed && !hot ? [] : suggestions?.items ?? []), [typed, hot, suggestions?.items]);

  const renderItem = useCallback(
    ({ item, index }: { item: string; index: number }) => (
      <Pressable
        android_ripple={theme.ripple}
        onPress={() => onPick(item)}
        style={{ flexDirection: 'row', alignItems: 'center', gap: 14, paddingHorizontal: 20, paddingVertical: 12 }}
      >
        {hot ? (
          <Text style={{ width: 24, color: index < 3 ? theme.accent : theme.muted, fontSize: 16, fontWeight: '700' }}>
            {index + 1}
          </Text>
        ) : (
          <Icon name="search" size={17} color={theme.muted} />
        )}
        <Text numberOfLines={1} style={{ flex: 1, color: theme.foreground, fontSize: 16 }}>
          {item}
        </Text>
      </Pressable>
    ),
    [theme.ripple, theme.foreground, theme.accent, theme.muted, onPick, hot],
  );
  const keyExtractor = useCallback((text: string, at: number) => `${at}:${text}`, []);
  const contentContainerStyle = useMemo(() => ({ paddingTop: head, paddingBottom: bottom }), [head, bottom]);
  const listHeader = useMemo(
    () =>
      hot && items.length ? (
        <View style={{ paddingHorizontal: 20, paddingVertical: 8 }}>
          <SectionTitle text={t('hot_searches')} />
        </View>
      ) : undefined,
    [hot, items.length],
  );

  return (
    <FlashList
      data={items}
      renderScrollComponent={Scroll}
      drawDistance={600}
      keyExtractor={keyExtractor}
      keyboardShouldPersistTaps="handled"
      contentContainerStyle={contentContainerStyle}
      ListHeaderComponent={listHeader}
      renderItem={renderItem}
    />
  );
});
