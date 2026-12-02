import {
  type Announcements,
  closestCenter,
  DndContext,
  type DragEndEvent,
  DragOverlay,
  PointerSensor,
  TraversalOrder,
  useSensor,
  useSensors,
} from '@dnd-kit/core';
import { SortableContext, useSortable, verticalListSortingStrategy } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { clsx } from 'clsx';
import { GripVertical, Play, X } from 'lucide-react';
import {
  type ComponentProps,
  type KeyboardEvent,
  memo,
  useId,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { formatTime } from '../../lib/format-time';
import { queueEntryKey } from '../../store/player-store';
import type { Track } from '../../types';
import { CoverArtImage } from '../shared/CoverArtImage';
import { VirtualizedList } from '../shared/VirtualizedList';

const UPCOMING_ROW_HEIGHT = 72;
const UPCOMING_VIRTUALIZE_THRESHOLD = 100;
const POINTER_SENSOR_OPTIONS = { activationConstraint: { distance: 6 } };
const AUTO_SCROLL_OPTIONS = { order: TraversalOrder.ReversedTreeOrder };

interface UpcomingQueueListProps {
  tracks: Track[];
  onPlay: (track: Track, index: number) => void;
  onRemove: (index: number) => void;
  onReorder: (sourceId: string, targetId: string) => boolean;
  isNeobrutalism?: boolean;
}

interface KeyboardReorder {
  sourceId: string;
  targetId: string;
}

export function UpcomingQueueList({
  tracks,
  onPlay,
  onRemove,
  onReorder,
  isNeobrutalism = false,
}: UpcomingQueueListProps) {
  const sensors = useSensors(useSensor(PointerSensor, POINTER_SENSOR_OPTIONS));
  const entryIds = useMemo(() => tracks.map(queueEntryKey), [tracks]);
  const isVirtualized = tracks.length >= UPCOMING_VIRTUALIZE_THRESHOLD;
  const instructionsId = useId();
  const scrollToIndexRef = useRef<((index: number) => void) | null>(null);
  const regularListRef = useRef<HTMLDivElement>(null);
  const [pointerDragId, setPointerDragId] = useState<string | null>(null);
  const [keyboardReorder, setKeyboardReorder] = useState<KeyboardReorder | null>(null);
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [announcement, setAnnouncement] = useState('');

  const pointerIndex = pointerDragId === null ? -1 : entryIds.indexOf(pointerDragId);
  const keyboardSource = keyboardReorder ? entryIds.indexOf(keyboardReorder.sourceId) : -1;
  const keyboardTarget = keyboardReorder ? entryIds.indexOf(keyboardReorder.targetId) : -1;
  const destinationIndex =
    keyboardSource < 0 || keyboardTarget < 0 ? keyboardSource : keyboardTarget;
  // Keep the grip mounted while a keyboard destination scrolls out of the original window.
  const pinnedId = pointerDragId ?? keyboardReorder?.sourceId ?? focusedId;
  const pinnedIndex = pinnedId === null ? undefined : entryIds.indexOf(pinnedId);
  const describePosition = (index: number) => `position ${index + 1} of ${tracks.length}`;

  const scrollToPosition = (index: number) => {
    if (isVirtualized) {
      scrollToIndexRef.current?.(index);
    } else {
      regularListRef.current
        ?.querySelector(`[data-queue-position="${index + 1}"]`)
        ?.scrollIntoView?.({ block: 'nearest' });
    }
  };

  const finishReorder = (sourceIndex: number, targetIndex: number) => {
    const track = tracks[sourceIndex];
    if (!track || targetIndex < 0) {
      setAnnouncement('Reorder cancelled.');
    } else if (sourceIndex === targetIndex) {
      setAnnouncement(`${track.title} stayed in ${describePosition(sourceIndex)}.`);
    } else if (onReorder(entryIds[sourceIndex], entryIds[targetIndex])) {
      setAnnouncement(`Moved ${track.title} to ${describePosition(targetIndex)}.`);
    } else {
      setAnnouncement('Reorder cancelled.');
    }
  };

  const toggleKeyboardReorder = (index: number) => {
    if (pointerDragId !== null) return;
    if (index === keyboardSource) {
      setKeyboardReorder(null);
      finishReorder(index, destinationIndex);
      return;
    }

    const sourceId = entryIds[index];
    setKeyboardReorder({ sourceId, targetId: sourceId });
    setAnnouncement(`Picked up ${tracks[index].title} at ${describePosition(index)}.`);
  };

  const cancelKeyboardReorder = () => {
    setKeyboardReorder(null);
    setAnnouncement('Reorder cancelled.');
  };

  const handleReorderKey = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;

    if (event.key === ' ' || event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) toggleKeyboardReorder(index);
      return;
    }
    if (index !== keyboardSource || !keyboardReorder) return;

    let next: number;
    switch (event.key) {
      case 'ArrowUp':
        next = Math.max(0, destinationIndex - 1);
        break;
      case 'ArrowDown':
        next = Math.min(tracks.length - 1, destinationIndex + 1);
        break;
      case 'Home':
        next = 0;
        break;
      case 'End':
        next = tracks.length - 1;
        break;
      case 'Escape':
        event.preventDefault();
        event.stopPropagation();
        cancelKeyboardReorder();
        scrollToPosition(index);
        return;
      default:
        return;
    }

    event.preventDefault();
    event.stopPropagation();
    if (next === destinationIndex) return;
    setKeyboardReorder({ ...keyboardReorder, targetId: entryIds[next] });
    setAnnouncement(`Destination ${describePosition(next)}.`);
    scrollToPosition(next);
  };

  const handlePointerDrop = ({ active, over }: DragEndEvent) => {
    setPointerDragId(null);
    const from = entryIds.indexOf(String(active.id));
    const to = over ? entryIds.indexOf(String(over.id)) : -1;
    finishReorder(from, to);
  };

  const pointerAnnouncements: Announcements = {
    onDragStart: ({ active }) => {
      const track = tracks[entryIds.indexOf(String(active.id))];
      return track ? `Picked up ${track.title}.` : undefined;
    },
    onDragOver: ({ over }) =>
      over?.data.current
        ? `Destination ${describePosition(over.data.current.position - 1)}.`
        : undefined,
    onDragEnd: () => undefined,
    onDragCancel: () => 'Reorder cancelled.',
  };

  const renderTrack = (track: Track, index: number) => {
    const id = entryIds[index];
    return (
      <SortableUpcomingRow
        id={id}
        track={track}
        position={index + 1}
        onPlay={() => onPlay(track, index)}
        onRemove={() => onRemove(index)}
        isNeobrutalism={isNeobrutalism}
        isDragging={index === keyboardSource}
        isDropTarget={index === destinationIndex}
        dragHandle={{
          'aria-describedby': instructionsId,
          'aria-pressed': index === keyboardSource,
          onClick: (event) => {
            if (event.detail === 0) toggleKeyboardReorder(index);
          },
          onFocus: () => setFocusedId(id),
          onBlur: () => {
            setFocusedId((focused) => (focused === id ? null : focused));
            if (index === keyboardSource) cancelKeyboardReorder();
          },
          onKeyDown: (event) => handleReorderKey(event, index),
        }}
      />
    );
  };

  const pointerTrack = tracks[pointerIndex];
  const scrollClassName = 'custom-scrollbar overflow-auto pr-3';

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      autoScroll={AUTO_SCROLL_OPTIONS}
      accessibility={{ announcements: pointerAnnouncements }}
      onDragStart={({ active }) => {
        setKeyboardReorder(null);
        setPointerDragId(String(active.id));
      }}
      onDragEnd={handlePointerDrop}
      onDragCancel={() => setPointerDragId(null)}
    >
      <p className="sr-only" id={instructionsId}>
        Press Space or Enter to pick up or drop a track. Use the Up and Down arrows to move one
        position, Home or End to move to the first or last position, and Escape to cancel.
      </p>
      <div className="sr-only" role="status" aria-label="Queue reorder">
        {announcement}
      </div>
      <SortableContext items={entryIds} strategy={verticalListSortingStrategy}>
        {isVirtualized ? (
          <VirtualizedList
            items={tracks}
            itemHeight={UPCOMING_ROW_HEIGHT}
            className={clsx(scrollClassName, isNeobrutalism ? 'h-[56vh]' : 'h-[50vh]')}
            containerProps={{ 'aria-label': 'Up next' }}
            getItemKey={queueEntryKey}
            pinnedIndex={pinnedIndex}
            scrollToIndexRef={scrollToIndexRef}
            renderItem={renderTrack}
          />
        ) : (
          <div
            role="list"
            aria-label="Up next"
            ref={regularListRef}
            className={clsx(
              scrollClassName,
              isNeobrutalism ? 'max-h-[56vh] space-y-2 pt-1' : 'max-h-[50vh] space-y-1.5',
            )}
          >
            {tracks.map((track, index) => (
              <div key={entryIds[index]} role="listitem">
                {renderTrack(track, index)}
              </div>
            ))}
          </div>
        )}
      </SortableContext>
      {typeof document !== 'undefined' &&
        createPortal(
          <DragOverlay dropAnimation={null} className="pointer-events-none">
            {pointerTrack && (
              <div aria-hidden="true" inert>
                <QueueRowBase
                  track={pointerTrack}
                  position={pointerIndex + 1}
                  isNeobrutalism={isNeobrutalism}
                  isDragging
                />
              </div>
            )}
          </DragOverlay>,
          document.body,
        )}
    </DndContext>
  );
}

interface QueueRowBaseProps {
  track: Track;
  position: number;
  onPlay?: () => void;
  onRemove?: () => void;
  dragHandle?: ComponentProps<'button'>;
  isDragging?: boolean;
  isDropTarget?: boolean;
  isNeobrutalism?: boolean;
}

const QueueRowBase = memo(
  ({
    track,
    position,
    onPlay,
    onRemove,
    dragHandle,
    isDragging = false,
    isDropTarget = false,
    isNeobrutalism = false,
  }: QueueRowBaseProps) => (
    <article
      className={clsx(
        'group relative flex h-[72px] items-center gap-4 px-4 transition-[color,background-color,border-color,opacity,box-shadow,transform,width,height,left,right,top,bottom] duration-[var(--motion-standard)]',
        isNeobrutalism
          ? [
              'border-2 border-black',
              isDropTarget ? 'bg-[var(--signal-active)]' : 'bg-white',
              isDragging
                ? 'shadow-[8px_8px_0_0_#000] z-10'
                : 'shadow-[4px_4px_0_0_#000] hover:-translate-x-[2px] hover:-translate-y-[2px] hover:shadow-[6px_6px_0_0_#000] hover:bg-[var(--neo-panel)]',
            ]
          : [
              'rounded-[16px] border border-transparent bg-transparent',
              'hover:border-white/[0.08] hover:bg-white/[0.03]',
              isDropTarget && 'ring-2 ring-inset ring-white/70',
              isDragging &&
                'border-white/[0.15] bg-white/[0.06] shadow-[0_8px_30px_rgba(0,0,0,0.3)] z-10',
            ],
      )}
    >
      <button
        type="button"
        className={clsx(
          'flex h-8 w-8 shrink-0 touch-none cursor-grab items-center justify-center active:cursor-grabbing',
          isNeobrutalism
            ? 'border-2 border-black bg-[var(--neo-panel)] text-black shadow-[2px_2px_0_0_#000]'
            : 'rounded-full text-white/40 transition-colors hover:bg-white/[0.12] group-hover:text-white/80 focus-visible:ring-2 focus-visible:ring-current focus-visible:text-white/80',
        )}
        aria-label={`Reorder ${track.title}, position ${position}`}
        title="Reorder track with Space or Enter"
        {...dragHandle}
      >
        <GripVertical
          aria-hidden="true"
          className="h-4 w-4"
          strokeWidth={isNeobrutalism ? 2.5 : 2}
        />
      </button>

      <p
        className={clsx(
          'w-6 shrink-0 text-center text-[13px] tabular-nums',
          isNeobrutalism
            ? 'font-mono font-black text-black'
            : 'font-semibold text-white/50 group-hover:text-white/90 transition-colors',
        )}
      >
        {position}
      </p>

      <button
        type="button"
        onClick={onPlay}
        className="relative shrink-0"
        aria-label={`Play ${track.title}`}
      >
        <CoverArtImage
          track={track}
          variant={isNeobrutalism ? 'album' : undefined}
          className="h-12 w-12 shadow-md"
          imgClassName="h-full w-full object-cover transition-transform group-hover:scale-105"
          roundedClassName={isNeobrutalism ? '' : 'rounded-[10px]'}
          iconClassName="h-5 w-5"
          alt={track.album}
        />
        <span
          className={clsx(
            'pointer-events-none absolute inset-0 flex items-center justify-center opacity-0 transition-[color,background-color,border-color,opacity,box-shadow,transform,width,height,left,right,top,bottom] duration-[var(--motion-standard)] group-hover:opacity-100',
            isNeobrutalism ? 'bg-black/40' : 'rounded-[10px] bg-black/40 backdrop-blur-[2px]',
          )}
        >
          <Play className="ml-0.5 h-4 w-4 fill-current text-white drop-shadow-md" />
        </span>
      </button>

      <div className="min-w-0 flex-1">
        <p
          className={clsx(
            'truncate text-[15px]',
            isNeobrutalism
              ? 'font-black uppercase tracking-tight text-black'
              : 'font-semibold text-white/90',
          )}
        >
          {track.title}
        </p>
        <p
          className={clsx(
            'truncate text-[13px] mt-0.5',
            isNeobrutalism
              ? 'font-bold uppercase tracking-[0.06em] text-[#595959]'
              : 'font-medium text-white/60',
          )}
        >
          {track.artist} • {track.album}
        </p>
      </div>

      <span
        className={clsx(
          'shrink-0 text-[13px] tabular-nums mr-2',
          isNeobrutalism
            ? 'font-mono font-black text-black/60'
            : 'font-medium text-white/50 group-hover:text-white/70 transition-colors',
        )}
      >
        {formatTime(track.duration)}
      </span>

      <div
        className={clsx(
          'flex items-center gap-2',
          isNeobrutalism
            ? 'opacity-100'
            : 'opacity-0 transition-opacity duration-[var(--motion-standard)] group-hover:opacity-100 focus-within:opacity-100',
        )}
      >
        <button
          type="button"
          onClick={onRemove}
          className={clsx(
            'flex h-9 w-9 items-center justify-center transition-[color,background-color,border-color,opacity,box-shadow,transform,width,height,left,right,top,bottom]',
            isNeobrutalism
              ? 'border-2 border-black bg-white text-black shadow-[2px_2px_0_0_#000] hover:bg-[var(--signal-danger)] hover:text-white active:translate-x-[2px] active:translate-y-[2px] active:shadow-none'
              : 'rounded-full bg-white/[0.06] hover:bg-red-500/30 hover:text-red-200 text-white/60',
          )}
          aria-label="Remove from queue"
        >
          <X className="h-4 w-4" />
        </button>
      </div>
    </article>
  ),
);
QueueRowBase.displayName = 'QueueRowBase';

type SortableUpcomingRowProps = QueueRowBaseProps & { id: string };

function SortableUpcomingRow({ id, dragHandle, ...row }: SortableUpcomingRowProps) {
  const { setNodeRef, setActivatorNodeRef, listeners, transform, transition, isDragging } =
    useSortable({ id, data: { position: row.position } });

  return (
    <div
      ref={setNodeRef}
      data-queue-position={row.position}
      style={{
        transform: CSS.Transform.toString(transform),
        transition,
        opacity: isDragging ? 0 : undefined,
      }}
    >
      <QueueRowBase
        {...row}
        dragHandle={{ ...dragHandle, ...listeners, ref: setActivatorNodeRef }}
      />
    </div>
  );
}
