export class PlaybackStartError extends Error {
  constructor(
    readonly stage: 'preflight' | 'decode' | 'stream',
    message: string,
  ) {
    super(message);
  }
}

export async function awaitPlaybackStart<T>(request: Promise<T>): Promise<T> {
  try {
    return await request;
  } catch (error) {
    if (error && typeof error === 'object' && 'stage' in error && 'message' in error) {
      const { stage, message } = error;
      if (
        (stage === 'preflight' || stage === 'decode' || stage === 'stream') &&
        typeof message === 'string'
      ) {
        throw new PlaybackStartError(stage, message);
      }
    }
    throw error;
  }
}
