import { describe, expect, it } from 'vitest';
import type { Card, Track } from '../types/core';
import { filterTrackIndices, paired, sortTracks } from '../utils/list';

const track = (id: string, name: string, album: string, durationMs: number): Track => ({
  provider: 'netease',
  id,
  name,
  alias: null,
  artists: 'Artist',
  artistList: [],
  album,
  albumId: '',
  coverUrl: null,
  durationMs,
  vip: false,
  likeKey: `netease:${id}`,
});

const card = (id: string): Card => ({
  route: { type: 'Playlist', provider: 'netease', id },
  id,
  title: id,
  subtitle: '',
  coverUrl: null,
  trackCount: 0,
  playCount: null,
});

describe('list utils', () => {
  it('pairs cards into rows of two including odd trailing element', () => {
    const out = paired([card('1'), card('2'), card('3')]);
    expect(out).toHaveLength(2);
    expect(out[0].pair.map((c) => c.id)).toEqual(['1', '2']);
    expect(out[1].pair.map((c) => c.id)).toEqual(['3']);
  });

  it('sorts tracks by default, title, album, and duration ascending/descending', () => {
    const tracks = [track('a', 'Charlie', 'Zeta', 300), track('b', 'Alpha', 'Mid', 100), track('c', 'Bravo', 'Alpha', 200)];
    expect(sortTracks(tracks, { by: 'default', down: false })).toEqual([0, 1, 2]);
    expect(sortTracks(tracks, { by: 'title', down: false })).toEqual([1, 2, 0]);
    expect(sortTracks(tracks, { by: 'title', down: true })).toEqual([0, 2, 1]);
    expect(sortTracks(tracks, { by: 'album', down: false })).toEqual([2, 1, 0]);
    expect(sortTracks(tracks, { by: 'duration', down: false })).toEqual([1, 2, 0]);
    expect(sortTracks(tracks, { by: 'duration', down: true })).toEqual([0, 2, 1]);
  });

  it('filters pre-ordered indices by multi-token substring match', () => {
    const texts = ['jay chou\nqing tian', 'eason chan\nfu kua', 'jay chou\nye qu'];
    expect(filterTrackIndices([2, 0, 1], '', texts)).toEqual([2, 0, 1]);
    expect(filterTrackIndices([2, 0, 1], 'jay qu', texts)).toEqual([2]);
    expect(filterTrackIndices([2, 0, 1], 'missing', texts)).toEqual([]);
  });
});
