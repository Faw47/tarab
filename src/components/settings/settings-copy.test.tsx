import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { version } from '../../../package.json';
import { SettingsShell } from './SettingsShell';
import { FullscreenPlayerSection } from './sections/FullscreenPlayerSection';

describe('settings labels', () => {
  it('shows the current version in the neobrutalism settings header', () => {
    render(
      <SettingsShell page="library" setPage={vi.fn()} isNeobrutalism>
        Content
      </SettingsShell>,
    );

    expect(screen.getByText(`Tarab v${version}`)).toBeVisible();
    expect(screen.getByRole('heading', { name: 'Settings' })).toBeVisible();
  });

  it('describes the fullscreen lyric size as a value on a scale', () => {
    render(<FullscreenPlayerSection />);

    const slider = screen.getByRole('slider', { name: 'Fullscreen lyric size' });
    expect(screen.getByText('50 / 100')).toBeVisible();
    expect(slider).toHaveAttribute('aria-valuetext', '50 / 100');
  });
});
