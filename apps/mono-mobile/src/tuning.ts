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
   * The crystal shows the picture smaller than it is (`glass`, measured), with its rim mirrored around it. The
   * flat one gets as small before (`shrink`), or both would be seen at once, one beside the other.
   * It also hangs lower by `hang` of its width, and is held that much higher for as long as it takes over.
   */
  turn: [0.1, 0.9],
  swap: [0.11, 0.22],
  glass: [0.921, 0.899],
  hang: 0.027,
  shrink: [0.03, 0.11],
  turnAway: [0, 0.6],
  swapAway: [0.6, 0.85],
  shrinkAway: [0.85, 1],
  /**
   * The box of the mini player grows into the page: `corner` is its radius on the way, `dark` the part of
   * the opening over which it takes the page's color. Everything flies from the mini player to its place: over `turn` what both have changes its colors,
   * and over `appear` all that the mini player lacks comes in. Up to `hand` the mini player's own
   * buttons fade into those that fly. `response` as above, only for this way, which is the longest.
   */
  box: {
    response: 16,
    corner: 32,
    dark: [0, 0.18],
    turn: [0.04, 0.13],
    hand: 0.015,
    appear: [0.55, 0.95],
  },
  /** Speed (points per second) from which a flick decides on its own. */
  flick: 500,
  /** Tabs under a list turn faster than the player opens: the list waits for them (rad/s). */
  tabs: 27,
  /** Scale of a button under the finger, of a wide one, and of a cover in a wall. */
  press: 0.88,
  pressWide: 0.95,
  pressTile: 0.965,
  /** How a button comes back: a finger let go of it, so it may swing a little. */
  release: { mass: 1, stiffness: 420, damping: 28 },
  /** How far something gives way past its end at the most, as a part of the screen. */
  give: 0.4,
  /** Pages slide in from this part of the screen, fading for `fade` ms. */
  /** `under`: how far the page below lags behind while a finger pulls the one in front away. */
  page: { shift: 1 / 8, fade: 160, under: 0.28 },
  /** Shapes that answer the finger: buttons, tabs, switches. */
  snap: { mass: 1, stiffness: 420, damping: 36 },
  /** Height of the mini player and of the tab bar below it. */
  mini: 57,
  nav: 64,
  titleSize: 23,
};

/** A critically damped spring at `damping` 1, like the desktop's. */
export function spring(velocity = 0, response = tuning.response) {
  'worklet';
  return {
    mass: 1,
    stiffness: response ** 2,
    damping: 2 * response * tuning.damping,
    velocity,
    overshootClamping: tuning.damping >= 1 ? (true as const) : (false as const),
  };
}

/** Goes on at the finger's speed and is done once nobody sees it move any more: something waits for its end. */
export function swift(velocity = 0) {
  'worklet';
  return {
    mass: 1,
    stiffness: tuning.tabs ** 2,
    damping: 2 * tuning.tabs,
    velocity,
    overshootClamping: true as const,
    energyThreshold: 1e-5,
  };
}
