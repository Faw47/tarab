const audioDevices = [
  { id: 'system', name: 'System default' },
  { id: 'headphones', name: 'Studio headphones' },
  { id: 'speakers', name: 'Desk speakers' },
];

export const invoke = async <T>(command: string): Promise<T> => {
  switch (command) {
    case 'list_audio_output_devices':
      return audioDevices as T;
    case 'set_audio_output_device':
    case 'set_audio_booster':
    case 'set_playback_speed':
    case 'revoke_library_grant':
    case 'plugin:log|log':
    case 'plugin:mini-player|send_intent':
      return undefined as T;
    case 'get_cover_art':
      return null as T;
    case 'list_library_grants':
      return [] as T;
    case 'select_library_folder':
      return null as T;
    case 'db_get_tracks_paginated':
    case 'db_get_recently_added':
    case 'db_get_most_played':
      return [] as T;
    case 'db_get_track_count':
      return 0 as T;
    case 'db_get_library_stats':
      return {
        trackCount: 0,
        totalDuration: 0,
        artistCount: 0,
        albumCount: 0,
        totalPlays: 0,
      } as T;
    default:
      throw new Error(`Storybook mock missing Tauri command: ${command}`);
  }
};

/** Outside Tauri the real function throws; cover-art URLs then use their fallback form. */
export const convertFileSrc = (_filePath: string, _protocol?: string): string => {
  throw new Error('convertFileSrc is not available in Storybook');
};
