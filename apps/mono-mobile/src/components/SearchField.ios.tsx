import { StyleSheet, TextInput, View, type TextInputProps } from 'react-native';
import { useTheme } from '../theme';
import { Glass } from './controls';
import { Icon } from './Icon';

/** React Native's field is a `UITextField`, with the system's own button to clear it. */
export function SearchField({
  value,
  onChange,
  hint,
  ...rest
}: { value: string; onChange: (text: string) => void; hint: string } & Omit<TextInputProps, 'value' | 'onChange'>) {
  const theme = useTheme();
  return (
    <View style={styles.search}>
      <Glass />
      <Icon name="search" size={18} color={theme.muted} />
      <TextInput
        style={[styles.input, { color: theme.foreground }]}
        value={value}
        onChangeText={onChange}
        placeholder={hint}
        placeholderTextColor={theme.muted}
        selectionColor={theme.accent}
        clearButtonMode="while-editing"
        returnKeyType="search"
        {...rest}
      />
    </View>
  );
}

const styles = StyleSheet.create({
  search: { flex: 1, height: 44, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 14 },
  input: { flex: 1, height: 44, fontSize: 17, paddingHorizontal: 8 },
});
