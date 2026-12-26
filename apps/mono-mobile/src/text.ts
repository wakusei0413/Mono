import { native } from './core';
import en from './shared/en.json';
import zh from './shared/zh.json';

const texts = { ...zh, ...(native.language().chinese ? {} : en) };

export type TextKey = keyof typeof zh;

/** A text of the app. Both languages have the same keys. */
export const t = (key: TextKey, ...args: (string | number)[]) =>
  texts[key].replace(/%(?:(\d)\$[sd]|%)/g, (_, at) => (at ? String(args[at - 1] ?? '') : '%'));
