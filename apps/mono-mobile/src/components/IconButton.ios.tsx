import { Button, Host, Image } from '@expo/ui/swift-ui';
import { accessibilityLabel, buttonStyle, contentShape, frame, glassEffect, shapes } from '@expo/ui/swift-ui/modifiers';
import type { StyleProp, ViewStyle } from 'react-native';
import { useTheme } from '../theme';
import type { OwnIcon } from './Icon';
import { SYMBOLS } from './symbols';

export type IconButtonProps = {
  name: OwnIcon;
  label: string;
  onPress: () => void;
  size?: number;
  icon?: number;
  color?: string;
  style?: StyleProp<ViewStyle>;
  /** It floats on its own. */
  glass?: boolean;
};

export function IconButton({ name, label, onPress, size = 48, icon = 20, color, style, glass }: IconButtonProps) {
  const theme = useTheme();
  // The pane is a little smaller than what can be touched.
  const pane = Math.min(size, 44);
  return (
    <Host style={[{ width: size, height: size }, style]} colorScheme={theme.dark ? 'dark' : 'light'}>
      <Button onPress={onPress} modifiers={[buttonStyle('plain'), accessibilityLabel(label)]}>
        <Image
          systemName={SYMBOLS[name]}
          size={icon * 0.9}
          color={color ?? theme.foreground}
          modifiers={[
            ...(glass
              ? [frame({ width: pane, height: pane }), glassEffect({ glass: { variant: 'regular', interactive: true }, shape: 'circle' })]
              : []),
            frame({ width: size, height: size }),
            contentShape(shapes.rectangle()),
          ]}
        />
      </Button>
    </Host>
  );
}
