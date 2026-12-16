import { type KeyboardEvent, type ReactNode, useEffect, useId, useState } from "react";

/** The index a navigation key moves the selection to, or `undefined` for any other key. */
export function moveTo(
  key: string,
  active: number,
  count: number,
  axis: "horizontal" | "vertical" = "vertical",
): number | undefined {
  if (count === 0) return undefined;
  switch (key) {
    case axis === "vertical" ? "ArrowDown" : "ArrowRight":
      return active < 0 ? 0 : Math.min(active + 1, count - 1);
    case axis === "vertical" ? "ArrowUp" : "ArrowLeft":
      return active < 0 ? count - 1 : Math.max(active - 1, 0);
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return undefined;
  }
}

type ListBoxProps<T> = {
  items: readonly T[];
  /** What the list holds, for assistive tech. */
  label: string;
  idOf: (item: T) => string;
  /** A modal detail needs explicit activation so arrow keys stay in the list. */
  openOnSelect: boolean;
  selected: string | undefined;
  select: (id: string | undefined) => unknown;
  /** Enter on the selected option: move on to what it opens. */
  onOpen: () => void;
  renderItem: (item: T) => ReactNode;
};

/**
 * A single-select list that keeps focus on itself and points at the selected option with
 * `aria-activedescendant`: the arrow keys, Home and End move the selection, Enter opens it,
 * Escape clears it, and the selected option scrolls into view. Options hold no controls of their
 * own, so a click anywhere on one selects it.
 */
export function ListBox<T>(props: ListBoxProps<T>) {
  const base = useId();
  const { items, idOf, selected, select } = props;
  const [cursor, setCursor] = useState<string>();
  const current = props.openOnSelect ? (selected ?? cursor) : selected;
  const active = current === undefined ? -1 : items.findIndex((item) => idOf(item) === current);
  const optionId = (index: number) => `${base}-option-${index}`;
  const activeId = active < 0 ? undefined : optionId(active);
  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  function onKeyDown(event: KeyboardEvent) {
    const next = moveTo(event.key, active, items.length);
    const target = next === undefined ? undefined : items[next];
    if (target !== undefined) {
      event.preventDefault();
      if (props.openOnSelect) setCursor(idOf(target));
      else select(idOf(target));
    } else if ((event.key === "Enter" || event.key === " ") && active >= 0) {
      event.preventDefault();
      if (props.openOnSelect) select(current);
      else props.onOpen();
    } else if (event.key === "Escape" && current !== undefined) {
      event.preventDefault();
      setCursor(undefined);
      if (selected !== undefined) select(undefined);
    }
  }

  return (
    <div
      role="listbox"
      tabIndex={0}
      aria-label={props.label}
      aria-activedescendant={activeId}
      onKeyDown={onKeyDown}
      onClick={(event) => {
        const option = (event.target as Element).closest<HTMLElement>('[role="option"]');
        if (option?.dataset.id !== undefined) {
          if (props.openOnSelect) setCursor(option.dataset.id);
          select(option.dataset.id);
        }
      }}
      className="group overflow-hidden rounded-lg border border-border bg-card shadow-raised"
    >
      {items.map((item, index) => (
        // biome-ignore lint/a11y/useFocusableInteractive: focus stays on the listbox, which names its selected option with aria-activedescendant (the WAI-ARIA listbox pattern).
        <div
          key={idOf(item)}
          id={optionId(index)}
          role="option"
          aria-selected={index === active}
          data-id={idOf(item)}
          className="relative grid cursor-pointer gap-0.5 border-b border-border px-3 py-2 text-[0.8125rem] transition-colors duration-150 last:border-b-0 before:absolute before:inset-y-2 before:left-0 before:w-0.5 before:rounded-full hover:bg-muted/50 aria-selected:bg-brand-subtle aria-selected:before:bg-brand group-focus-visible:aria-selected:ring-1 group-focus-visible:aria-selected:ring-ring group-focus-visible:aria-selected:ring-inset"
        >
          {props.renderItem(item)}
        </div>
      ))}
    </div>
  );
}
