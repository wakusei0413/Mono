import { beforeEach, describe, expect, it, vi } from 'vitest';
import { clearCoverUrlCache, resolveCachedCoverUrl } from '../utils/imageCache';

describe('imageCache', () => {
  beforeEach(() => clearCoverUrlCache());

  it('memoizes resolved cover URLs per pixel size and URL', () => {
    const resolve = vi.fn((url: string, px: number) => `${url}?w=${px}`);

    expect(resolveCachedCoverUrl('https://example.com/a.jpg', 96, resolve)).toBe('https://example.com/a.jpg?w=96');
    expect(resolveCachedCoverUrl('https://example.com/a.jpg', 96, resolve)).toBe('https://example.com/a.jpg?w=96');
    expect(resolveCachedCoverUrl('https://example.com/a.jpg', 192, resolve)).toBe('https://example.com/a.jpg?w=192');
    expect(resolve).toHaveBeenCalledTimes(2);
  });

  it('evicts the oldest entry past the 1000-entry FIFO cap', () => {
    const resolve = vi.fn((url: string, px: number) => `${url}?w=${px}`);

    for (let i = 0; i <= 1000; i++) {
      resolveCachedCoverUrl(`https://example.com/${i}.jpg`, 96, resolve);
    }
    expect(resolve).toHaveBeenCalledTimes(1001);

    // Entry 1 should still be cached, while entry 0 was evicted.
    resolveCachedCoverUrl('https://example.com/1.jpg', 96, resolve);
    expect(resolve).toHaveBeenCalledTimes(1001);

    resolveCachedCoverUrl('https://example.com/0.jpg', 96, resolve);
    expect(resolve).toHaveBeenCalledTimes(1002);
  });
});
