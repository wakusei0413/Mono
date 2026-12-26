import type { Track } from '../types/core';

/** How many songs are spelled at once: a few milliseconds' worth. */
const PART = 150;

/** What a filter finds the songs of a list by: their names, and those in pinyin. */
export class SearchTexts {
  readonly plain: string[];
  private readonly all: string[] = [];

  constructor(
    tracks: Track[],
    private readonly spell: (texts: string[]) => string[],
  ) {
    this.plain = tracks.map(({ name, artists, album, alias }) => `${name}\n${artists}\n${album}\n${alias ?? ''}`.toLowerCase());
  }

  /** Spells a few more. Whether some are left. */
  spellSome(count = PART): boolean {
    const from = this.all.length;
    const texts = this.plain.slice(from, from + count);
    if (texts.length > 0) {
      const spelled = this.spell(texts);
      texts.forEach((text, at) => this.all.push(`${text}\n${spelled[at] ?? ''}`));
    }
    return this.all.length < this.plain.length;
  }

  /** With all of them, the rest at once. */
  spelled(): string[] {
    if (this.all.length < this.plain.length) this.spellSome(this.plain.length);
    return this.all;
  }
}
