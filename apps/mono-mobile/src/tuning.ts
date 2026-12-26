/**
 * Everything that decides how the player feels, in one place. Save this file
 * and the phone shows the result at once, without a build.
 */
export const tuning = {
  /** Opening the player and swiping to the lyrics: higher answers faster (rad/s). */
  response: 19,
  /** How far below 1 the springs bounce; 1 lands softly without any. */
  damping: 1,
  /** Cover width as a part of the screen. */
  cover: 0.88,
  /** How the player's spare height is shared out: above the cover, below it, above the progress bar, above the buttons; the rest stays below them. */
  room: { cover: 0.27, title: 0.1, seek: 0.2, buttons: 0.12 },
  /** Corner radius of the flat covers. */
  coverRadius: 10,
  /**
   * The crystal flies as the cover does and unwinds with the finger: `turn` is the part of the opening
   * over which it gets its angle, `swap` the one over which it takes over from the flat cover, where it
   * still faces the viewer. `turnAway` and `swapAway` are the same for the swipe to the lyrics.
   */
  turn: [0.1, 0.9],
  swap: [0.04, 0.2],
  turnAway: [0, 0.6],
  swapAway: [0.6, 0.9],
  /** Part of the opening after which texts and buttons fade in. */
  contentFrom: 0.4,
  /** Speed (points per second) from which a flick decides on its own. */
  flick: 500,
  /** Scale of a button under the finger. */
  press: 0.88,
  /** Pages slide in from this part of the screen, fading for `fade` ms. */
  page: { shift: 1 / 8, fade: 160 },
  /** Shapes that answer the finger: buttons, tabs, switches. */
  snap: { mass: 1, stiffness: 420, damping: 36 },
  /** Height of the mini player and of the tab bar below it. */
  mini: 57,
  nav: 64,
  titleSize: 23,
};

/** A critically damped spring at `damping` 1, like the desktop's. */
export function spring(velocity = 0) {
  'worklet';
  return {
    mass: 1,
    stiffness: tuning.response ** 2,
    damping: 2 * tuning.response * tuning.damping,
    velocity,
    overshootClamping: tuning.damping >= 1 ? (true as const) : (false as const),
  };
}
