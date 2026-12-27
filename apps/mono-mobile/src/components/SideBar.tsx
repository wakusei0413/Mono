import type { OwnIcon } from './Icon';

/** Width of the column beside the pages. */
export const SIDE_BAR = 0;

export type SideBarProps = {
  tabs: { icon: OwnIcon; filled: OwnIcon; label: string }[];
  selected: number;
  onSelect: (at: number) => void;
};

/** Only where `navPlace` says so. */
export const SideBar = (_: SideBarProps) => null;
