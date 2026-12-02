import { emit } from '@tauri-apps/api/event';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { useLaunchFileIntents } from '../useLaunchFileIntents';

afterEach(() => {
  cleanup();
  clearMocks();
});

it('shows the full folder path when asking for import consent', async () => {
  mockIPC(
    (command) => {
      if (command === 'list_launch_file_intents') {
        return [
          {
            id: 'file-intent',
            displayName: 'Track.flac',
            folderPath: '/home/listener/Music/Album',
          },
        ];
      }
      throw new Error(`Unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );

  const { result } = renderHook(() =>
    useLaunchFileIntents({ scanFolder: vi.fn(), setLibraryFolders: vi.fn() }),
  );

  await waitFor(() => expect(result.current).not.toBeNull());
  expect(result.current?.secondaryLabel).toBe('Import folder');
  expect(result.current?.detail).toContain('/home/listener/Music/Album');
});

it('loads the full folder path through native IPC after a path-free event', async () => {
  const list = vi.fn(() => [] as { id: string; displayName: string; folderPath: string }[]);
  mockIPC(
    (command) => {
      if (command === 'list_launch_file_intents') return list();
      throw new Error(`Unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );
  const { result } = renderHook(() =>
    useLaunchFileIntents({ scanFolder: vi.fn(), setLibraryFolders: vi.fn() }),
  );
  await waitFor(() => expect(list).toHaveBeenCalled());
  list.mockReturnValue([{ id: 'file-intent', displayName: 'Track.flac', folderPath: '/Music' }]);

  await act(async () => emit('launch-file-intent'));

  await waitFor(() => expect(result.current?.detail).toBe('/Music'));
});

it('keeps Play once available when the containing folder cannot be granted', async () => {
  let unresolved = true;
  const resolve = vi.fn((action: string) => {
    if (action === 'importFolder') throw new Error('Choose a folder inside your home directory.');
    unresolved = false;
    return null;
  });
  mockIPC(
    (command, args) => {
      if (command === 'list_launch_file_intents') {
        return unresolved
          ? [{ id: 'file-intent', displayName: 'Track.flac', folderPath: '/home/listener' }]
          : [];
      }
      if (command === 'resolve_launch_file_intent') {
        return resolve(Reflect.get(args ?? {}, 'action'));
      }
      throw new Error(`Unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );

  const { result } = renderHook(() =>
    useLaunchFileIntents({ scanFolder: vi.fn(), setLibraryFolders: vi.fn() }),
  );
  await waitFor(() => expect(result.current?.secondaryLabel).toBe('Import folder'));
  await act(async () => result.current?.onSecondary?.());

  expect(resolve).toHaveBeenCalledWith('importFolder');
  expect(result.current?.confirmLabel).toBe('Play once');
  expect(result.current?.busy).toBe(false);

  await act(async () => result.current?.onConfirm());
  expect(resolve).toHaveBeenCalledWith('playOnce');
  expect(result.current).toBeNull();
});
