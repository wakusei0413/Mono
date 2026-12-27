import { Glass } from '../../components/controls';
import type { Theme } from '../../theme';
import { MINI_RADIUS } from './layout';

/** Glass has its own edge and shadow. */
export const miniLook = (_: Theme) => ({ borderWidth: 0, overflow: 'visible' as const });
export const miniRing = (_: Theme) => ({ overflow: 'visible' as const });

export const MiniGlass = () => <Glass shape="roundedRectangle" cornerRadius={MINI_RADIUS} />;

/** The box shows the glass below it, until the page's own color comes in. */
export const BoxGround = () => null;
