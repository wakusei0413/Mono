import { useMemo } from 'react';
import { ScrollView, StyleSheet, type StyleProp, type ViewStyle } from 'react-native';
import { brandIcon, Connected } from '../../components/Primitives';
import { t } from '../../i18n';
import { useCoreStore } from '../../store/coreStore';
import { LOCAL } from '../../types/core';

/** Every platform together, one of them, or the music on the phone. `null` is all. */
export function SourceFilter({
  selected,
  onSelect,
  style,
}: {
  selected: string | null;
  onSelect: (key: string | null) => void;
  style?: StyleProp<ViewStyle>;
}) {
  const accounts = useCoreStore((s) => s.accounts);
  const choices = useMemo(
    () => [
      { key: null as string | null, label: t('all_sources') },
      ...(accounts ?? []).map(({ provider, name }) => ({ key: provider as string | null, label: name, icon: brandIcon(provider) })),
      { key: LOCAL as string | null, label: t('local_short'), icon: brandIcon(LOCAL) },
    ],
    [accounts],
  );
  return (
    <ScrollView
      horizontal
      showsHorizontalScrollIndicator={false}
      keyboardShouldPersistTaps="handled"
      style={[{ flexGrow: 0 }, style]}
      contentContainerStyle={styles.filter}
    >
      <Connected selected={selected} onSelect={onSelect} choices={choices} />
    </ScrollView>
  );
}

const styles = StyleSheet.create({ filter: { paddingHorizontal: 16 } });
