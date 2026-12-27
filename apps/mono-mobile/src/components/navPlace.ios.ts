import { Platform } from 'react-native';
import { WIDE } from '../hooks/useWide';

/** Where the tabs are: a bar below or above the pages, or a column beside them. */
export type NavPlace = 'bottom' | 'top' | 'side';

/** So wide a screen that lies has room for a column with the tabs. */
const TWO_COLUMNS = 1000;

/** Where Apple has them on an iPad. */
export function navPlace(width: number, height: number): NavPlace {
  if (Platform.OS !== 'ios' || !Platform.isPad || width < WIDE) return 'bottom';
  return width > height && width >= TWO_COLUMNS ? 'side' : 'top';
}
