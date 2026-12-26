import { describe, expect, it } from 'vitest';
import type { Route, Track } from '../types/core';
import { albumOf, artistsOf, providerOf, routeKey } from '../utils/route';

const makeTrack = (overrides: Partial<Track> = {}): Track => ({
  provider: 'netease',
  id: '100',
  name: 'Song',
  alias: null,
  artists: 'Artist A, Artist B',
  artistList: [
    { id: '1', name: 'Artist A' },
    { id: '0', name: 'Unknown Zero' },
    { id: '', name: 'Unknown Empty' },
    { id: '2', name: 'Artist B' },
  ],
  album: 'Album',
  albumId: '200',
  coverUrl: null,
  durationMs: 180000,
  vip: false,
  likeKey: 'netease:100',
  ...overrides,
});

describe('route utils', () => {
  it('produces unique collision-free keys for swapped fields and embedded newlines', () => {
    const a: Route = { type: 'Playlist', provider: 'netease', id: '123' };
    const b: Route = { type: 'Playlist', provider: '123', id: 'netease' };
    const c: Route = { type: 'Album', provider: 'netease', id: '123' };
    const d: Route = { type: 'Search', keyword: 'a\nb' };
    const e: Route = { type: 'Playlist', provider: 'a', id: 'b' };
    const f: Route = { type: 'Home' };
    const g: Route = { type: 'Recent' };
    const h: Route = { type: 'Charts' };
    const i: Route = { type: 'Library' };
    const j: Route = { type: 'Daily', provider: 'netease' };
    const k: Route = { type: 'Radio', provider: 'netease' };
    const l: Route = { type: 'Liked', provider: 'netease' };
    const m: Route = { type: 'Artist', provider: 'netease', id: '123' };
    const n: Route = { type: 'Chart', provider: 'netease', id: '123' };
    const o: Route = { type: 'Hybrid', id: 'hybrid-1' };

    const all = [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o].map(routeKey);
    expect(new Set(all).size).toBe(all.length);
  });

  it('produces stable identical keys for equivalent routes regardless of property order', () => {
    const r1: Route = { type: 'Playlist', provider: 'qq', id: '42' };
    const r2: Route = { id: '42', provider: 'qq', type: 'Playlist' };
    expect(routeKey(r1)).toBe(routeKey(r2));
  });

  it('extracts provider, valid artists, and valid album route', () => {
    const track = makeTrack();
    expect(providerOf({ type: 'Playlist', provider: 'qq', id: '1' })).toBe('qq');
    expect(providerOf({ type: 'Home' })).toBeNull();
    expect(artistsOf(track)).toEqual([
      { id: '1', name: 'Artist A' },
      { id: '2', name: 'Artist B' },
    ]);
    expect(albumOf(track)).toEqual({ type: 'Album', provider: 'netease', id: '200' });
    expect(albumOf(makeTrack({ albumId: '0' }))).toBeNull();
    expect(albumOf(makeTrack({ albumId: '' }))).toBeNull();
  });
});
