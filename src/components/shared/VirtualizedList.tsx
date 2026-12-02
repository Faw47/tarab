import { defaultRangeExtractor, type Range, useVirtualizer } from '@tanstack/react-virtual';
import type { CSSProperties, HTMLAttributes, ReactNode, UIEvent } from 'react';
import { useCallback, useEffect, useRef } from 'react';

type ScrollToIndexAlign = 'auto' | 'start' | 'center' | 'end';

interface VirtualizedListProps<T> {
  items: T[];
  itemHeight: number;
  overscan?: number;
  className?: string;
  style?: CSSProperties;
  /** A custom container role such as listbox supplies its own item semantics in renderItem. */
  containerProps?: Omit<
    HTMLAttributes<HTMLDivElement>,
    'children' | 'className' | 'style' | 'ref' | 'onScroll'
  >;
  renderItem: (item: T, index: number) => ReactNode;
  getItemKey?: (item: T, index: number) => string | number;
  onRangeChange?: (start: number, end: number) => void;
  onScroll?: (event: UIEvent<HTMLDivElement>) => void;
  scrollToIndexRef?: { current: ((index: number, align?: ScrollToIndexAlign) => void) | null };
  /** Keeps a focused or dragged row mounted when it leaves the rendered window. */
  pinnedIndex?: number;
  /** Called when scroll position passes 90% of content (for load more). Throttled. */
  onScrollNearEnd?: () => void;
}

export function VirtualizedList<T>({
  items,
  itemHeight,
  overscan = 8,
  className,
  style,
  renderItem,
  getItemKey,
  onRangeChange,
  onScroll,
  scrollToIndexRef,
  pinnedIndex,
  containerProps,
  onScrollNearEnd,
}: VirtualizedListProps<T>) {
  const containerRef = useRef<HTMLDivElement>(null);
  const throttleRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const role = containerProps?.role ?? 'list';
  const itemKey = useCallback(
    (index: number) => getItemKey?.(items[index], index) ?? index,
    [getItemKey, items],
  );
  const rangeExtractor = useCallback(
    (range: Range) => {
      const indexes = defaultRangeExtractor(range);
      if (
        pinnedIndex === undefined ||
        pinnedIndex < 0 ||
        pinnedIndex >= range.count ||
        indexes.includes(pinnedIndex)
      ) {
        return indexes;
      }
      return [...indexes, pinnedIndex].sort((left, right) => left - right);
    },
    [pinnedIndex],
  );

  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => containerRef.current,
    estimateSize: () => itemHeight,
    overscan,
    getItemKey: itemKey,
    rangeExtractor,
  });

  const virtualItems = virtualizer.getVirtualItems();

  useEffect(() => {
    if (!scrollToIndexRef) return;
    scrollToIndexRef.current = (index, align = 'auto') =>
      virtualizer.scrollToIndex(index, { align });
    return () => {
      scrollToIndexRef.current = null;
    };
  }, [scrollToIndexRef, virtualizer]);

  useEffect(() => {
    if (onRangeChange && virtualItems.length > 0) {
      onRangeChange(virtualItems[0].index, virtualItems[virtualItems.length - 1].index);
    }
  }, [virtualItems, onRangeChange]);

  useEffect(() => {
    if (!onScrollNearEnd || items.length === 0) return;
    const node = containerRef.current;
    if (!node) return;

    const check = () => {
      const { scrollTop, clientHeight, scrollHeight } = node;
      if (scrollHeight <= 0) return;
      if (scrollTop + clientHeight >= 0.9 * scrollHeight) {
        if (throttleRef.current) return;
        onScrollNearEnd();
        throttleRef.current = setTimeout(() => {
          throttleRef.current = null;
        }, 400);
      }
    };

    check();
    node.addEventListener('scroll', check, { passive: true });
    return () => {
      node.removeEventListener('scroll', check);
      if (throttleRef.current) clearTimeout(throttleRef.current);
    };
  }, [onScrollNearEnd, items.length]);

  return (
    <div
      ref={containerRef}
      {...containerProps}
      role={role}
      onScroll={onScroll}
      className={className}
      style={{ ...style, position: 'relative' }}
    >
      <div
        role="presentation"
        style={{
          height: `${virtualizer.getTotalSize()}px`,
          width: '100%',
          position: 'relative',
        }}
      >
        {virtualItems.map((virtualItem) => (
          <div
            key={virtualItem.key}
            role={role === 'list' ? 'listitem' : 'presentation'}
            aria-setsize={role === 'list' ? items.length : undefined}
            aria-posinset={role === 'list' ? virtualItem.index + 1 : undefined}
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              width: '100%',
              height: `${virtualItem.size}px`,
              transform: `translateY(${virtualItem.start}px)`,
            }}
          >
            {renderItem(items[virtualItem.index], virtualItem.index)}
          </div>
        ))}
      </div>
    </div>
  );
}
