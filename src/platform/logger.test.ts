import { warn } from '@tauri-apps/plugin-log';
import { describe, expect, it, vi } from 'vitest';
import { formatErrorLog, logger, safeStringify } from './logger';

vi.mock('@tauri-apps/plugin-log', () => ({
  attachConsole: vi.fn(),
  debug: vi.fn(),
  error: vi.fn(),
  info: vi.fn(),
  trace: vi.fn(),
  warn: vi.fn(),
}));

describe('logger redaction', () => {
  it('redacts path-like metadata values', () => {
    expect(safeStringify({ filePath: 'C:\\Users\\me\\Music\\track.mp3' })).toBe(
      '{"filePath":"[redacted]"}',
    );
  });

  it('redacts sensitive metadata keys', () => {
    expect(safeStringify({ nested: { accessToken: 'secret-token', api_key: 'secret-key' } })).toBe(
      '{"nested":{"accessToken":"[redacted]","api_key":"[redacted]"}}',
    );
  });

  it('omits stack traces when stack inclusion is disabled', () => {
    const error = new Error('failed');
    error.stack = 'stack with C:\\Users\\me\\secret.txt';

    const formatted = formatErrorLog('app', 'Something failed', error, { token: 'secret' }, false);

    expect(formatted).toContain('Something failed');
    expect(formatted).toContain('"token":"[redacted]"');
    expect(formatted).not.toContain('Stack:');
    expect(formatted).not.toContain('secret.txt');
  });

  it('redacts local paths in plain warnings, errors, and included stack traces', () => {
    logger.warn('library', 'Could not open /home/listener/Music/private.flac');
    expect(warn).toHaveBeenCalledWith('[library] [redacted]');

    const error = new Error('Could not open C:/Users/listener/Music/private.flac');
    error.stack = 'at read (C:\\Users\\listener\\Music\\private.flac:1)';
    const formatted = formatErrorLog('library', 'Playback failed', error, undefined, true);

    expect(formatted).toBe('[library] Playback failed | Error: [redacted] | Stack: [redacted]');
  });
});
