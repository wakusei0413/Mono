import { describe, expect, it } from 'vitest';
import {
  cacheLabel,
  decibels,
  dots,
  formatErrorMessage,
  formatSignal,
  frequency,
  kilohertz,
  stripStoragePrefix,
  time,
} from '../utils/format';

describe('format utils', () => {
  it('joins truthy dot parts cleanly', () => {
    expect(dots('a', false, null, undefined, 0, '', 'b')).toBe('a · b');
    expect(dots(null, undefined)).toBe('');
  });

  it('formats durations safely including hours and invalid numbers', () => {
    expect(time(0)).toBe('0:00');
    expect(time(-5000)).toBe('0:00');
    expect(time(Number.NaN)).toBe('0:00');
    expect(time(65000)).toBe('1:05');
    expect(time(3661000)).toBe('1:01:01');
  });

  it('formats decibels, frequencies, and signal specs', () => {
    expect(decibels(0.01)).toBe('0');
    expect(decibels(-0.04)).toBe('0');
    expect(decibels(3.5)).toBe('+3.5');
    expect(decibels(-2.25)).toBe('-2.3');
    expect(kilohertz(44100)).toBe('44.1 kHz');
    expect(kilohertz(48000)).toBe('48 kHz');
    expect(frequency(500)).toBe('500');
    expect(frequency(4000)).toBe('4k');
    expect(
      formatSignal(
        { format: 'flac', sampleRate: 44100, bits: 16, bitrateKbps: 900, channels: 2 },
        (n) => `${n} ch`,
      ),
    ).toBe('FLAC · 44.1 kHz / 16 bit · 900 kbps · 2 ch');
  });

  it('strips storage prefix and formats cache limits', () => {
    expect(stripStoragePrefix('/storage/emulated/0/Music/a.flac')).toBe('Music/a.flac');
    expect(stripStoragePrefix('/storage/emulated/0/Music', true)).toBe('/Music');
    expect(cacheLabel(0, 'Off')).toBe('Off');
    expect(cacheLabel(512, 'Off')).toBe('512 MB');
    expect(cacheLabel(2048, 'Off')).toBe('2 GB');
  });

  it('sanitizes upstream HTTP HTML and oversized error messages', () => {
    const labels = {
      riskControl: (status: string) => `limited:${status}`,
      serverError: (status: string) => `server:${status}`,
      invalidResponse: () => 'invalid',
    };
    const bili412 = `Bilibili HTTP error (412): <!DOCTYPE html>
<html lang="zh-cn">
<head>
<meta http-equiv="Access-Control-Allow-Origin" content="*" />
<meta http-equiv="Page-Enter" content="blendTrans(Duration=0.5)">
<meta http-equiv`;
    expect(formatErrorMessage(bili412, labels)).toBe('limited:412');
    expect(formatErrorMessage('Bilibili HTTP error (429, retry-after: 3): <html>blocked</html>', labels)).toBe('limited:429');
    expect(formatErrorMessage('Bilibili HTTP error (502): <html><head><title>Bad Gateway</title></head></html>', labels)).toBe(
      'server:502',
    );
    expect(formatErrorMessage('<!DOCTYPE html><html><body>error</body></html>', labels)).toBe('invalid');
    expect(formatErrorMessage('Bilibili HTTP error (412): <!DOCTYPE html><html></html>')).toBe('Bilibili (412)');
    expect(formatErrorMessage('Network   timeout\nplease retry', labels)).toBe('Network timeout please retry');
    const long = 'x'.repeat(260);
    const truncated = formatErrorMessage(long, labels);
    expect(truncated.length).toBe(220);
    expect(truncated.endsWith('…')).toBe(true);
  });
});
