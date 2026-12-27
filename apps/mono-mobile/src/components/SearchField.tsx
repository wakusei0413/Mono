import { StyleSheet, TextInput, View, type TextInputProps } from 'react-native';
import { t } from '../i18n';
import { LIFT, useTheme } from '../theme';
import { Icon } from './Icon';
import { IconButton } from './Primitives';

export function SearchField({
  value,
  onChange,
  hint,
  ...rest
}: { value: string; onChange: (text: string) => void; hint: string } & Omit<TextInputProps, 'value' | 'onChange'>) {
  const theme = useTheme();
  return (
    <View style={[styles.search, { backgroundColor: theme.raised, boxShadow: LIFT }]}>
      <Icon name="search" size={19} color={theme.muted} />
      <TextInput
        style={[styles.input, { color: theme.foreground }]}
        value={value}
        onChangeText={onChange}
        placeholder={hint}
        placeholderTextColor={theme.muted}
        cursorColor={theme.accent}
        selectionColor={`${theme.accent}66`}
        returnKeyType="search"
        {...rest}
      />
      {value !== '' && <IconButton name="close" label={t('clear')} onPress={() => onChange('')} size={46} icon={18} color={theme.muted} />}
    </View>
  );
}

const styles = StyleSheet.create({
  search: { flex: 1, height: 46, borderRadius: 23, flexDirection: 'row', alignItems: 'center', paddingLeft: 14 },
  input: { flex: 1, fontSize: 16, paddingVertical: 0, paddingHorizontal: 10 },
});
