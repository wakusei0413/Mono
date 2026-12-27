import { GestureStateManager, usePanGesture, type NativeGesture, type PanGesture } from 'react-native-gesture-handler';
import { withSpring, withTiming } from 'react-native-reanimated';
import { spring, tuning } from '../tuning';

/** How a page comes in over the one before it, and leaves again. */
export const pageMotion = (width: number) => {
  const shift = width * tuning.page.shift;
  const { fade } = tuning.page;
  return {
    entering: () => {
      'worklet';
      return {
        initialValues: { opacity: 0, transform: [{ translateX: shift }] },
        animations: { opacity: withTiming(1, { duration: fade }), transform: [{ translateX: withSpring(0, spring()) }] },
      };
    },
    exiting: () => {
      'worklet';
      return {
        initialValues: { opacity: 1, transform: [{ translateX: 0 }] },
        animations: {
          opacity: withTiming(0, { duration: fade }),
          transform: [{ translateX: withTiming(shift, { duration: fade * 1.4 }) }],
        },
      };
    },
  };
};

/**
 * For a native control that is dragged: as soon as a finger lands on it, the gestures around it give up.
 * This one never starts itself, since that would take the touch from the control.
 */
export function useOwnTouch(outer: (PanGesture | NativeGesture)[]) {
  const tags = outer.map(({ handlerTag }) => handlerTag);
  return usePanGesture({
    minDistance: 100000,
    onBegin: () => {
      'worklet';
      // No callback in here: React Compiler moves it out of the worklet, and calling it ends the app.
      for (const tag of tags) GestureStateManager.fail(tag);
    },
  });
}
