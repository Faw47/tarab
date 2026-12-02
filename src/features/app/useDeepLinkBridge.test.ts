import { describe, expect, it } from 'vitest';
import { parseDeepLink } from './useDeepLinkBridge';

describe('parseDeepLink', () => {
  it('accepts a bounded search intent', () => {
    expect(parseDeepLink('tarab://open/search?q=Fairuz')).toEqual({
      kind: 'search',
      query: 'Fairuz',
    });
  });

  it.each(['a'.repeat(64), `v2-${'a'.repeat(64)}`])('accepts the playback identifier %s', (id) => {
    expect(parseDeepLink(`tarab://open/play?id=${id.toUpperCase()}`)).toEqual({
      kind: 'play',
      publicId: id,
    });
  });

  it.each([
    'https://open/search?q=Fairuz',
    'tarab://other/search?q=Fairuz',
    'tarab://open/search',
    `tarab://open/search?q=${'x'.repeat(201)}`,
    'tarab://open/play?id=/Users/alice/Music/song.mp3',
    `tarab://open/play?id=v3-${'a'.repeat(64)}`,
    `tarab://open/play?id=v2-${'a'.repeat(63)}`,
    `tarab://open/play?id=v2-${'a'.repeat(64)}%0A`,
    'tarab://open/unknown',
  ])('rejects unsupported or unsafe input: %s', (url) => {
    expect(parseDeepLink(url)).toBeNull();
  });
});
