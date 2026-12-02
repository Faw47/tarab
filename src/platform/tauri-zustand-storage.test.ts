import { expect, it, vi } from 'vitest';
import { fixedStoreSet } from '../lib/tauri-commands';
import { createTauriZustandStorage, subscribeToSettingsSaveFailure } from './tauri-zustand-storage';

vi.unmock('./tauri-zustand-storage');
vi.mock('../lib/tauri-commands', () => ({
  fixedStoreSet: vi.fn(),
}));
vi.mock('./logger', () => ({ logger: { error: vi.fn() } }));

it('reports a failed save once until a later save succeeds', async () => {
  const storage = createTauriZustandStorage('settings.json');
  const write = () => storage.setItem('tarab-settings', '{"state": {"autoWatch": false}}');
  const writeError = new Error('disk full');
  vi.mocked(fixedStoreSet).mockRejectedValue(writeError);

  await write();
  const listener = vi.fn();
  const unsubscribe = subscribeToSettingsSaveFailure(listener);
  try {
    await write();
    expect(listener.mock.calls).toEqual([[true]]);

    vi.mocked(fixedStoreSet).mockResolvedValueOnce(undefined);
    await write();
    await write();
    expect(listener.mock.calls).toEqual([[true], [false], [true]]);
  } finally {
    unsubscribe();
  }
});
