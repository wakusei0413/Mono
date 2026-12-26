import { useEffect, useState } from 'react';
import { Keyboard } from 'react-native';

export function useKeyboardHeight(): number {
  const [height, setHeight] = useState(0);
  useEffect(() => {
    const show = Keyboard.addListener('keyboardDidShow', (e) => setHeight(e.endCoordinates.height));
    const hide = Keyboard.addListener('keyboardDidHide', () => setHeight(0));
    return () => {
      show.remove();
      hide.remove();
    };
  }, []);
  return height;
}

export const useKeyboardVisible = (): boolean => useKeyboardHeight() > 0;

/**
 * Returns bottom padding needed to clear the software keyboard without double-padding
 * when Android `adjustResize` has already shrunk the root viewport.
 */
export function useKeyboardInset(viewportHeight: number, fullHeight: number): number {
  const keyboardHeight = useKeyboardHeight();
  if (keyboardHeight <= 0) return 0;
  const shrunk = Math.max(0, fullHeight - viewportHeight);
  return Math.max(0, keyboardHeight - shrunk);
}
