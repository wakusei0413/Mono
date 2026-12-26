import { Text } from 'react-native';
import { useTheme } from '../../theme';

export function Group({ title }: { title: string }) {
  const theme = useTheme();
  return (
    <Text style={{ color: theme.muted, fontSize: 13, fontWeight: '600', marginLeft: 24, marginTop: 20, marginBottom: 8 }}>
      {title}
    </Text>
  );
}
