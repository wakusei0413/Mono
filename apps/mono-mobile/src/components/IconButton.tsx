import type { StyleProp, ViewStyle } from 'react-native';
import { useTheme } from '../theme';
import { Icon, type IconName } from './Icon';
import { Press } from './Primitives';

export type IconButtonProps = {
  name: IconName;
  label: string;
  onPress: () => void;
  size?: number;
  icon?: number;
  color?: string;
  style?: StyleProp<ViewStyle>;
  /** It floats on its own; iOS puts it on glass. */
  glass?: boolean;
};

export function IconButton({ name, label, onPress, size = 48, icon = 20, color, style }: IconButtonProps) {
  const theme = useTheme();
  return (
    <Press onPress={onPress} label={label} style={[{ width: size, height: size, borderRadius: size / 2 }, style]}>
      <Icon name={name} size={icon} color={color ?? theme.foreground} />
    </Press>
  );
}
