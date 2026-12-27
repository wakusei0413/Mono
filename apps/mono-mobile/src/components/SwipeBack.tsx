import type { ReactNode } from 'react';
import type { SharedValue } from 'react-native-reanimated';

/** How far a page is pulled away (0 to 1), and whether the one below it is to be seen for that. */
export type Pull = { part: SharedValue<number>; on: SharedValue<boolean> };
export type SwipeBackProps = { onBack: () => void; enabled?: boolean; pull?: Pull; children: ReactNode };

/** Android has a gesture of its own for this, which ends in `useBack`. */
export const SwipeBack = ({ children }: SwipeBackProps) => <>{children}</>;
