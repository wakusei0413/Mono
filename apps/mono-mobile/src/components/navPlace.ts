/** Where the tabs are: a bar below or above the pages, or a column beside them. */
export type NavPlace = 'bottom' | 'top' | 'side';

export const navPlace = (_width: number, _height: number): NavPlace => 'bottom';
