type Bag = Record<string, unknown>;

const isBag = (value: unknown): value is Bag => typeof value === 'object' && value !== null;

/**
 * `next` with every part that equals the one in `prev` replaced by that, so that what did not change
 * stays the same object and nothing that shows it is drawn again. Returns `prev` itself if all is equal.
 *
 * Only for plain data that nobody else holds: `next` is changed in place.
 */
export function share<T>(prev: unknown, next: T): T {
  if (Object.is(prev, next)) return next;
  if (!isBag(prev) || !isBag(next)) return next;
  if (Array.isArray(next)) return Array.isArray(prev) ? (shareList(prev, next) as T) : next;
  if (Array.isArray(prev)) return next;

  const into = next as Bag;
  const keys = Object.keys(into);
  let same = keys.length === Object.keys(prev).length;
  for (const key of keys) {
    const before = prev[key];
    const now = into[key];
    if (before === now) {
      if (now === undefined && !(key in prev)) same = false;
      continue;
    }
    const kept = share(before, now);
    if (kept !== now) into[key] = kept;
    if (!Object.is(kept, before)) same = false;
  }
  return (same ? prev : next) as T;
}

function shareList(prev: unknown[], next: unknown[]): unknown[] {
  // Where something was put in or taken out, what follows is found from the end.
  const moved = prev.length - next.length;
  let same = moved === 0;
  for (let at = 0; at < next.length; at++) {
    let kept = share(prev[at], next[at]);
    if (moved !== 0 && !Object.is(kept, prev[at]) && isBag(kept)) {
      const other = prev[at + moved];
      if (isBag(other)) kept = share(other, kept);
    }
    if (kept !== next[at]) next[at] = kept;
    if (same && !Object.is(kept, prev[at])) same = false;
  }
  return same ? prev : next;
}

/** The same for a set of texts. */
export function shareSet(prev: Set<string>, next: string[]): Set<string> {
  // One that names a text twice only costs a new set.
  return prev.size === next.length && next.every((text) => prev.has(text)) ? prev : new Set(next);
}
