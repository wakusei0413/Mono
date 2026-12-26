const MAX_TRACKED = 1000;
const coverUrlCache = new Map<string, string>();

/** Bounded FIFO cache avoiding synchronous JNI/Rust coverUrl calls on recycled list rows. */
export function resolveCachedCoverUrl(url: string, px: number, resolve: (url: string, px: number) => string): string {
  const key = `${px}\0${url}`;
  const cached = coverUrlCache.get(key);
  if (cached !== undefined) return cached;
  const resolved = resolve(url, px);
  if (coverUrlCache.size >= MAX_TRACKED) {
    const oldest = coverUrlCache.keys().next().value;
    if (oldest !== undefined) coverUrlCache.delete(oldest);
  }
  coverUrlCache.set(key, resolved);
  return resolved;
}

export function clearCoverUrlCache(): void {
  coverUrlCache.clear();
}
