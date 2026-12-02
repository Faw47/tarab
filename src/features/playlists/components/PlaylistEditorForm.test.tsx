import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { PlaylistEditorForm } from './PlaylistEditorForm';

it('edits a saved genre rule and requires a genre before saving', async () => {
  const onSave = vi.fn();
  render(
    <PlaylistEditorForm
      mode="edit"
      initial={{
        name: 'Jazz',
        playlistType: 'Smart',
        smartRules: [{ ByGenre: { genre: 'Jazz' } }],
      }}
      onCancel={vi.fn()}
      onSave={onSave}
    />,
  );

  expect(screen.getByRole('combobox')).toHaveValue('ByGenre');
  const genre = screen.getByRole('textbox', { name: 'Genre' });
  const save = screen.getByRole('button', { name: 'Save' });
  expect(genre).toHaveValue('Jazz');
  await waitFor(() => expect(save).toBeEnabled());

  fireEvent.change(genre, { target: { value: '  ' } });
  await waitFor(() => expect(save).toBeDisabled());

  fireEvent.change(genre, { target: { value: '  R&B/Soul  ' } });
  await waitFor(() => expect(save).toBeEnabled());
  fireEvent.click(save);
  await waitFor(() =>
    expect(onSave).toHaveBeenCalledWith({
      name: 'Jazz',
      playlistType: 'Smart',
      folderPath: undefined,
      smartRules: [{ ByGenre: { genre: 'R&B/Soul' } }],
    }),
  );
});
