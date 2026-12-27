/**
 * Walks through the app by itself, for the screenshots `ios.yml` takes in the simulator, where nobody
 * can tap. Only a bundle built with `EXPO_PUBLIC_TOUR` contains it.
 */
import { choose, confirm } from './components/Sheet';
import { showPlatforms } from './features/accounts';
import { showQueue } from './features/player/QueueSheet';
import { showEqualizer } from './features/sound/EqualizerSheet';
import { showSound } from './features/sound/ListeningSheet';
import { showTrackMenu } from './features/tracks/TrackMenuSheet';
import { core, currentCore } from './store/coreStore';
import { nav, useNavStore } from './store/navStore';

/** What only a mounted view can do. */
export const stops: { openPlayer?: () => void } = {};

const closeSheets = () => useNavStore.setState({ layers: [] });
const track = () => currentCore('player')?.track;

const STEPS: [string, () => void][] = [
  ['home', () => {}],
  ['search', () => nav.select('Search')],
  ['library', () => nav.select('Library')],
  ['mine', () => nav.select('Mine')],
  ['page', () => {
    nav.select('Home');
    const card = currentCore('home')?.items.find((item) => item.card)?.card;
    if (!card) return;
    nav.open(card.route, false, card);
    core.playWhenReady(card.route);
  }],
  ['settings', () => nav.settings(true)],
  ['choose', () => choose('Choose', [{ key: 1, label: 'One' }, { key: 2, label: 'Two' }], 1, () => {})],
  ['equalizer', () => {
    nav.settings(false);
    showEqualizer();
  }],
  ['sound', () => {
    closeSheets();
    setTimeout(showSound, 1500);
  }],
  ['platforms', () => {
    closeSheets();
    setTimeout(showPlatforms, 1500);
  }],
  ['track-menu', () => {
    closeSheets();
    const song = track();
    if (song) setTimeout(() => showTrackMenu(song), 1500);
  }],
  ['queue', () => {
    closeSheets();
    setTimeout(showQueue, 1500);
  }],
  ['player', () => {
    closeSheets();
    setTimeout(() => stops.openPlayer?.(), 1500);
  }],
  ['confirm', () => confirm({ title: 'Confirm', detail: 'Detail', action: 'Delete', run: () => {} })],
];

/** `ios.yml` takes a picture a moment after each `tour: name` in the log (ms). */
const FIRST = 25000;
const EACH = 8000;

export function start() {
  STEPS.forEach(([name, run], at) =>
    setTimeout(() => {
      console.log(`tour: ${name}`);
      run();
    }, FIRST + at * EACH),
  );
}
