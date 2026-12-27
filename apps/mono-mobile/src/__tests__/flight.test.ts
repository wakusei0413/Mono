import { expect, it } from 'vitest';
import { computeFlights, computePlayerLayout, MINI_AT, MINI_COVER, NAMES, offsetOf } from '../features/player/layout';

const size = { width: 411, height: 914 };
const layout = computePlayerLayout(size, { top: 40, bottom: 24 });
const flights = computeFlights(size, layout);
const { page } = NAMES;
const steps = Array.from({ length: 101 }, (_, at) => at / 100);

it('starts where the mini player has it and ends at home', () => {
  for (const flight of Object.values(flights)) {
    expect(offsetOf(0, flight).x).toBeCloseTo(flight.x);
    expect(offsetOf(0, flight).y).toBeCloseTo(flight.y);
    expect(offsetOf(1, flight).x).toBeCloseTo(0);
    expect(offsetOf(1, flight).y).toBeCloseTo(0);
  }
  expect(layout.inset + flights.title.x).toBeCloseTo(MINI_AT.names);
});

it('keeps the title below the cover once that has grown, and in line with its left edge', () => {
  for (const at of steps.filter((step) => step >= 0.1)) {
    const { x, y } = offsetOf(at, flights.title);
    const scale = 1 + (flights.title.scale - 1) * (1 - at);
    const top = layout.metaTop + page.top + page.titleLine / 2 + y - (page.titleLine / 2) * scale;
    const from = layout.from.y + MINI_COVER;
    const bottom = from + (layout.coverTop + layout.cover - from) * at;
    expect(top).toBeGreaterThan(bottom - 1);
    const left = layout.from.x + (layout.inset - layout.from.x) * at;
    if (at >= 0.44) expect(layout.inset + x).toBeCloseTo(left);
  }
});

it('moves together what belongs together', () => {
  for (const at of steps) {
    expect(offsetOf(at, flights.likes).y).toBeCloseTo(offsetOf(at, flights.title).y);
    for (const name of ['mode', 'previous', 'next', 'queue', 'seek'] as const) {
      expect(offsetOf(at, flights[name]).y).toBeCloseTo(offsetOf(at, flights.play).y);
    }
  }
});
