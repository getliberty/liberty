import { X } from "lucide-react";
import { type ReactNode, type Ref, useRef } from "react";
import { Button, IconButton } from "./button";
import { cn } from "./cn";
import { Kbd } from "./kbd";
import { ListBox } from "./list-box";
import { LoadMore, type Pagination } from "./load-more";
import { Sheet } from "./sheet";
import { useMedia } from "./use-media";

/** Which record is open, and the way to open another or none. */
export type Selection = {
  selected: string | undefined;
  select: (id: string | undefined) => unknown;
};

/** Where both panes fit side by side; narrower screens open the detail in a sheet. */
const wideScreen = "(min-width: 64rem)";

type SplitPaneProps<T> = {
  /** Fill the row until a detail opens, for lists with multiple columns. */
  expandList?: boolean;
  /** The list's paging; a list read in one request has none. */
  query?: Pagination;
  pages: readonly { result: readonly T[] }[];
  /** What the list holds, for assistive tech. */
  label: string;
  idOf: (item: T) => string;
  /** The open record's heading and accessible name. */
  titleOf: (item: T) => string;
  selection: Selection;
  /** A record in the list: what tells it apart, never a control. */
  renderItem: (item: T) => ReactNode;
  /** The open record: everything about it and what can be done to it. */
  renderDetail: (item: T) => ReactNode;
  empty: ReactNode;
};

/**
 * A list beside the record it has open. The list is a keyboard listbox (`ListBox`); the open
 * record is the `selection`, which the caller keeps (the address, in a route). Wide screens show
 * both panes, the detail following the page as it scrolls; narrow ones open the detail in a sheet.
 */
export function SplitPane<T>(props: SplitPaneProps<T>) {
  const { query, selection } = props;
  if (query?.error) throw query.error;
  const wide = useMedia(wideScreen, true);
  const detail = useRef<HTMLElement>(null);
  const items = props.pages.flatMap((page) => page.result);
  if (items.length === 0) return props.empty;
  const { selected, select } = selection;
  const open =
    selected === undefined ? undefined : items.find((item) => props.idOf(item) === selected);
  const close = () => select(undefined);
  const panel = open !== undefined && (
    // A key per record: another record's detail starts afresh, never with this one's drafts.
    <DetailFrame
      key={props.idOf(open)}
      frame={wide ? "pane" : "sheet"}
      title={props.titleOf(open)}
      onClose={close}
      ref={detail}
    >
      {props.renderDetail(open)}
    </DetailFrame>
  );
  const missing = selected !== undefined && open === undefined && (
    <Missing id={selected} query={query} onClear={close} />
  );
  return (
    <Layout
      wide={wide}
      expandList={props.expandList}
      list={
        <ListBox
          items={items}
          openOnSelect={!wide}
          label={props.label}
          idOf={props.idOf}
          selected={selected}
          select={select}
          onOpen={() => detail.current?.focus()}
          renderItem={props.renderItem}
        />
      }
      query={query}
      panel={panel}
      missing={missing}
      sheetTitle={open === undefined ? props.label : props.titleOf(open)}
      onClose={close}
    />
  );
}

/** Both panes side by side on wide screens; on narrow ones the list, and the detail in a sheet. */
function Layout(props: {
  wide: boolean;
  expandList?: boolean;
  list: ReactNode;
  query?: Pagination;
  /** The open record's detail, or `false` while none is open. */
  panel: ReactNode;
  /** What to say when the address names a record the loaded pages lack, else `false`. */
  missing: ReactNode;
  sheetTitle: string;
  onClose: () => void;
}) {
  const list = (
    <div className="grid min-w-0 grid-cols-1 content-start gap-3">
      {props.list}
      {props.query && <LoadMore query={props.query} />}
    </div>
  );
  if (props.wide) {
    const detail = props.panel || props.missing || (!props.expandList && <Unselected />);
    return (
      <div
        className={cn(
          "grid items-start gap-4",
          props.expandList
            ? detail
              ? "grid-cols-[minmax(0,1fr)_minmax(20rem,42%)]"
              : "grid-cols-1"
            : "grid-cols-[minmax(0,19rem)_minmax(0,1fr)]",
        )}
      >
        {list}
        {detail && <div className="sticky top-17">{detail}</div>}
      </div>
    );
  }
  return (
    <div className="grid gap-3">
      {props.missing}
      {list}
      <Sheet
        side="right"
        open={props.panel !== false}
        onOpenChange={(opened) => {
          if (!opened) props.onClose();
        }}
        title={props.sheetTitle}
      >
        {props.panel}
      </Sheet>
    </div>
  );
}

const frames = {
  pane: "max-h-[calc(100dvh-5.5rem)] rounded-lg border border-border bg-card shadow-raised",
  sheet: "h-full",
} as const;

type Frame = keyof typeof frames;

/** The open record under its heading, with the button that closes it. */
function DetailFrame(props: {
  frame: Frame;
  title: string;
  onClose: () => void;
  ref: Ref<HTMLElement>;
  children: ReactNode;
}) {
  return (
    <section
      ref={props.ref}
      tabIndex={-1}
      aria-label={props.title}
      data-slot="split-detail"
      className={cn("flex flex-col overflow-hidden", frames[props.frame])}
    >
      <header className="flex h-11 shrink-0 items-center gap-2 border-b border-border pr-2 pl-4">
        <h3 className="min-w-0 flex-1 truncate text-sm font-semibold tracking-tight">
          {props.title}
        </h3>
        <IconButton size="icon-sm" aria-label="Close details" onClick={props.onClose}>
          <X aria-hidden />
        </IconButton>
      </header>
      <div className="grid min-h-0 content-start gap-5 overflow-y-auto p-4">{props.children}</div>
    </section>
  );
}

/** A quiet surface in the detail pane while nothing is open. */
function Notice(props: { children: ReactNode }) {
  return (
    <div
      data-slot="split-detail"
      className="grid justify-items-start gap-3 rounded-lg border border-dashed border-border px-5 py-6 text-[0.8125rem] text-muted-foreground"
    >
      {props.children}
    </div>
  );
}

function Unselected() {
  return (
    <Notice>
      <p className="text-foreground">Select an entry to see its details and actions.</p>
      <p className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
        <Kbd>↑</Kbd>
        <Kbd>↓</Kbd> move, <Kbd>Enter</Kbd> opens, <Kbd>Esc</Kbd> closes
      </p>
    </Notice>
  );
}

/** The address names a record the loaded pages do not hold: look further, or let it go. */
function Missing(props: { id: string; query?: Pagination; onClear: () => void }) {
  const more = props.query?.hasNextPage === true;
  return (
    <Notice>
      <p className="text-foreground">
        <code className="ident">{props.id}</code> is not in the loaded pages.{" "}
        {more ? "Load more to look further." : "It may have been deleted."}
      </p>
      {more && props.query ? (
        <LoadMore query={props.query} />
      ) : (
        <Button variant="secondary" size="sm" onClick={props.onClear}>
          Clear selection
        </Button>
      )}
    </Notice>
  );
}
