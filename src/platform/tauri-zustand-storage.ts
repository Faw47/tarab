import type { StateStorage } from 'zustand/middleware';
import { fixedStoreGet, fixedStoreRemove, fixedStoreSet } from '../lib/tauri-commands';
import { logger } from './logger';

const DOMAIN = 'TauriZustandStorage';
let pendingSettingsWrite = Promise.resolve();
let settingsSaveFailed = false;
const saveFailureListeners = new Set<(failed: boolean) => void>();

export const waitForSettingsWrites = () => pendingSettingsWrite;

export function subscribeToSettingsSaveFailure(listener: (failed: boolean) => void) {
  saveFailureListeners.add(listener);
  if (settingsSaveFailed) listener(true);
  return () => {
    saveFailureListeners.delete(listener);
  };
}

function updateSettingsSaveFailure(failed: boolean) {
  if (settingsSaveFailed === failed) return;
  settingsSaveFailed = failed;
  saveFailureListeners.forEach((listener) => listener(failed));
}

const queueSettingsWrite = (operation: string, write: () => Promise<void>) => {
  const save = async () => {
    try {
      await write();
      updateSettingsSaveFailure(false);
    } catch (error) {
      logger.error(DOMAIN, operation, error);
      updateSettingsSaveFailure(true);
    }
  };
  // Each write contains the whole settings snapshot, including the online-lyrics choice.
  pendingSettingsWrite = pendingSettingsWrite.then(save, save);
  return pendingSettingsWrite;
};

/**
 * Custom Zustand storage implementation that uses the native fixed store.
 * This ensures settings are persisted to a file in the app data directory
 * rather than relying on the browser's localStorage.
 */
export const createTauriZustandStorage = (_storePath: 'settings.json'): StateStorage => ({
  getItem: async (name: string): Promise<string | null> => {
    try {
      const value = await fixedStoreGet('settings', name);
      return value ? JSON.stringify(value) : null;
    } catch (err) {
      logger.error(DOMAIN, `Failed to get item "${name}"`, err);
      return null;
    }
  },
  setItem: (name: string, value: string) =>
    queueSettingsWrite(`Failed to set item "${name}"`, () =>
      fixedStoreSet('settings', name, JSON.parse(value)),
    ),
  removeItem: (name: string) =>
    queueSettingsWrite(`Failed to remove item "${name}"`, () => fixedStoreRemove('settings', name)),
});
