import type { Route, Track } from '../types/core';

/**
 * Collision-free canonical key for any `Route`.
 * Explicitly orders fields per variant so swapped values or embedded delimiters cannot collide.
 */
export function routeKey(route: Route): string {
  switch (route.type) {
    case 'Home':
    case 'Recent':
    case 'Charts':
    case 'Library':
      return JSON.stringify([route.type]);
    case 'Daily':
    case 'Radio':
    case 'Liked':
      return JSON.stringify([route.type, route.provider]);
    case 'Playlist':
    case 'Album':
    case 'Artist':
    case 'Chart':
      return JSON.stringify([route.type, route.provider, route.id]);
    case 'Hybrid':
      return JSON.stringify([route.type, route.id]);
    case 'Search':
      return JSON.stringify([route.type, route.keyword]);
  }
}

const knownId = (id: string) => id !== '' && id !== '0';

export const artistsOf = (track: Track) => track.artistList.filter(({ id }) => knownId(id));

export const albumOf = (track: Track): Route | null =>
  knownId(track.albumId) ? { type: 'Album', provider: track.provider, id: track.albumId } : null;

export const providerOf = (route: Route): string | null => ('provider' in route ? route.provider : null);
