import { describe, expect, it, vi } from 'vitest';
import en from '../shared/en.json';
import zh from '../shared/zh.json';

vi.mock('../native/module', () => ({
  readLanguage: () => ({ chosen: 'en', chinese: false }),
}));

const placeholders = (text: string) => [...text.matchAll(/%\d\$[sd]/g)].map((m) => m[0]).sort();

describe('i18n', () => {
  it('maintains identical key sets and placeholders between zh.json and en.json', () => {
    const zhKeys = Object.keys(zh).sort();
    const enKeys = Object.keys(en).sort();
    expect(enKeys).toEqual(zhKeys);

    for (const key of zhKeys as (keyof typeof zh)[]) {
      expect(placeholders(en[key]), `placeholder mismatch for key "${key}"`).toEqual(placeholders(zh[key]));
    }
  });

  it('interpolates positional arguments and escaped percent signs', async () => {
    const { t, formatUserError } = await import('../i18n');
    expect(t('track_count', 42)).toBe('42 songs');
    expect(t('heard', 85)).toBe('85% heard');
    expect(formatUserError('Bilibili HTTP error (412): <!DOCTYPE html><html lang="zh-cn"><head>')).toBe(
      'Request temporarily limited (HTTP 412). Try again later',
    );
  });
});
