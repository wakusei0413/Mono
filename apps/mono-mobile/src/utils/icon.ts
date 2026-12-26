type IconPath = { d: string; fill: boolean; stroke: number; transform: string };

/** A relative start counts from the end of the path before it, and what follows it are relative lines. */
const absolute = (d: string) =>
  d.trim().replace(/^m\s*(-?(?:\d+\.?\d*|\.\d+))[\s,]*(-?(?:\d+\.?\d*|\.\d+))[\s,]*(?=(.?))/, (_, x: string, y: string, after: string) =>
    `M${x} ${y}${/[-.\d]/.test(after) ? 'l' : ''}`,
  );

/** Joins paths that are drawn alike: each one is a view of its own, and every row of a list has icons. */
export function joined<T extends IconPath>(paths: T[]): T[] {
  const out: T[] = [];
  for (const path of paths) {
    const last = out.at(-1);
    if (last && last.fill === path.fill && last.stroke === path.stroke && !last.transform && !path.transform) {
      out[out.length - 1] = { ...last, d: `${last.d}${absolute(path.d)}` };
    } else {
      out.push(path);
    }
  }
  return out;
}
