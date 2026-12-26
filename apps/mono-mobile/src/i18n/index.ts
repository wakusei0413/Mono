import { readLanguage } from '../native/module';
import en from '../shared/en.json';
import zh from '../shared/zh.json';
import { formatErrorMessage } from '../utils/format';

const texts = { ...zh, ...(readLanguage().chinese ? {} : en) };

export type TextKey = keyof typeof zh;

/** A text of the app. Both languages have the same keys. */
export const t = (key: TextKey, ...args: (string | number)[]): string =>
  texts[key].replace(/%(?:(\d)\$[sd]|%)/g, (_, at) => (at ? String(args[Number(at) - 1] ?? '') : '%'));

export const formatUserError = (raw: string): string =>
  formatErrorMessage(raw, {
    riskControl: (status) => t('error_rate_limited', status),
    serverError: (status) => t('error_server_html', status),
    invalidResponse: () => t('error_invalid_response'),
  });
