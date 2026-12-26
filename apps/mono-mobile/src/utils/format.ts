import type { Signal } from '../types/core';

export const dots = (...parts: (string | null | undefined | false | 0)[]) => parts.filter(Boolean).join(' · ');

export const time = (ms: number): string => {
  const safe = Number.isFinite(ms) && ms > 0 ? ms : 0;
  const h = Math.floor(safe / 3600000);
  const m = Math.floor((safe / 60000) % 60);
  const s = Math.floor((safe / 1000) % 60);
  return h ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`;
};

export const decibels = (db: number): string =>
  Math.abs(db) < 0.05 ? '0' : `${db > 0 ? '+' : ''}${Number(db.toFixed(1))}`;

export const kilohertz = (hz: number): string => `${Number((hz / 1000).toFixed(1))} kHz`;

export const frequency = (hz: number): string => (hz >= 1000 ? `${Math.round(hz / 1000)}k` : `${Math.round(hz)}`);

/** "FLAC · 44.1 kHz / 16 bit · 900 kbps", as far as it is known. */
export const formatSignal = (
  { format, sampleRate, bits, bitrateKbps, channels }: Pick<Signal, 'format' | 'sampleRate' | 'bits' | 'bitrateKbps' | 'channels'>,
  channelsLabel: (count: number) => string,
): string =>
  dots(
    format?.toUpperCase(),
    sampleRate && kilohertz(sampleRate) + (bits ? ` / ${bits} bit` : ''),
    bitrateKbps && `${bitrateKbps} kbps`,
    channels && channelsLabel(channels),
  );

export const stripStoragePrefix = (path: string, keepLeadingSlash = false): string =>
  path.replace(keepLeadingSlash ? '/storage/emulated/0' : '/storage/emulated/0/', '');

export const cacheLabel = (mb: number, offLabel: string): string =>
  mb === 0 ? offLabel : mb < 1024 ? `${mb} MB` : `${mb / 1024} GB`;

export type ErrorFormatLabels = {
  riskControl: (status: string) => string;
  serverError: (status: string) => string;
  invalidResponse: () => string;
};

const HTTP_ERROR_RE = /^(.+?)\s+HTTP error\s+\((\d{3})(?:,\s*retry-after:\s*[^)]+)?\):\s*([\s\S]+)$/i;
const HTML_START_RE = /^\s*(?:<!doctype|<(?:html|head|body)\b)/i;
const HTML_TAG_RE = /<\/?[a-z][^>]*>|<(?:meta|script|style|div|title|link)\b/i;
const MAX_ERROR_LENGTH = 220;

/**
 * Turns raw upstream HTTP/HTML error strings into concise user-facing text.
 * Protects older native builds (before Rust provider updates) from rendering raw markup.
 */
export const formatErrorMessage = (raw: string, labels?: ErrorFormatLabels): string => {
  const httpMatch = HTTP_ERROR_RE.exec(raw);
  if (httpMatch) {
    const [, prefix, status, body] = httpMatch;
    if (HTML_START_RE.test(body) || HTML_TAG_RE.test(body)) {
      if (status === '412' || status === '429') {
        return labels ? labels.riskControl(status) : `${prefix} (${status})`;
      }
      return labels ? labels.serverError(status) : `${prefix} (${status})`;
    }
  }
  if (HTML_START_RE.test(raw)) {
    return labels ? labels.invalidResponse() : 'Invalid server response';
  }
  const normalized = raw.replace(/\s+/g, ' ').trim();
  return normalized.length > MAX_ERROR_LENGTH
    ? `${normalized.slice(0, MAX_ERROR_LENGTH - 1).trimEnd()}…`
    : normalized;
};
