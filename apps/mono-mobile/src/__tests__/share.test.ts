import { describe, expect, it } from 'vitest';
import { share, shareSet } from '../utils/share';

const song = (id: number) => ({ id, name: `S${id}`, artistList: [{ id: `a${id}`, name: 'A' }], cover: null as string | null });
const songs = (...ids: number[]) => ids.map(song);

describe('share', () => {
  it('returns the old value when nothing changed', () => {
    const prev = { tracks: songs(1, 2, 3), status: { type: 'Ready' }, gain: undefined };
    expect(share(prev, { tracks: songs(1, 2, 3), status: { type: 'Ready' }, gain: undefined })).toBe(prev);
  });

  it('keeps what is equal around a change', () => {
    const prev = { tracks: songs(1, 2, 3), loading: false };
    const loading = share(prev, { tracks: songs(1, 2, 3), loading: true });
    expect(loading).not.toBe(prev);
    expect(loading).toEqual({ tracks: songs(1, 2, 3), loading: true });
    expect(loading.tracks).toBe(prev.tracks);

    const renamed = songs(1, 2, 3);
    renamed[1].name = 'new';
    const next = share(prev.tracks, renamed);
    expect(next[0]).toBe(prev.tracks[0]);
    expect(next[1]).toMatchObject({ id: 2, name: 'new' });
    expect(next[1].artistList).toBe(prev.tracks[1].artistList);
    expect(next[2]).toBe(prev.tracks[2]);
  });

  it('finds the rest of a list after songs were added or taken out', () => {
    const prev = songs(1, 2, 3, 4);
    const cases = [[1, 2, 3, 4, 5], [9, 1, 2, 3, 4], [1, 9, 2, 3, 4], [2, 3, 4], [1, 3, 4], [1, 2, 3], []];
    for (const ids of cases) {
      const next = share(prev, songs(...ids));
      expect(next).toEqual(songs(...ids));
      for (const track of next) {
        const old = prev.find(({ id }) => id === track.id);
        if (old) expect(track).toBe(old);
      }
    }
    expect(prev).toEqual(songs(1, 2, 3, 4));
  });

  it('never mixes up kinds of values', () => {
    expect(share([1], { 0: 1 })).toEqual({ 0: 1 });
    expect(share({ a: 1 }, null)).toBeNull();
    expect(share(null, { a: 1 })).toEqual({ a: 1 });
    expect(share({ a: 1, b: 2 }, { a: 1 })).toEqual({ a: 1 });
    expect(share({ a: 1 }, { a: 1, b: undefined })).toHaveProperty('b');
    const later: string[] = [];
    expect(share([], later)).toEqual([]);
  });

  it('keeps an equal set', () => {
    const prev = new Set(['a', 'b']);
    expect(shareSet(prev, ['b', 'a'])).toBe(prev);
    expect(shareSet(prev, ['a', 'c'])).toEqual(new Set(['a', 'c']));
    expect(shareSet(prev, ['a'])).toEqual(new Set(['a']));
  });
});
