import { Platform } from 'react-native';
import { WIDE } from '../hooks/useWide';

/** Whether the bar with the tabs stands at the top of a screen this wide, where Apple has it on an iPad. */
export const navOnTop = (width: number): boolean => Platform.OS === 'ios' && Platform.isPad && width >= WIDE;
