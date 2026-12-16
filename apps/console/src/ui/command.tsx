import { Autocomplete } from "@base-ui/react/autocomplete";
import { Search } from "lucide-react";
import type { ComponentProps, ReactNode } from "react";
import { cn } from "./cn";

/**
 * A search over commands, shadcn's Command on Base UI's Autocomplete: the input has the combobox
 * role and the list the listbox role; the arrow keys and Enter move through it with
 * `aria-activedescendant` while focus stays in the input. The caller ranks `items` itself
 * (`filter` is off), so the order on screen is the order given; the first match is always
 * highlighted, so Enter picks it.
 */
export function Command<Item>(props: {
  items: readonly Item[];
  query: string;
  onQueryChange: (query: string) => void;
  itemToString: (item: Item) => string;
  children: ReactNode;
}) {
  return (
    <Autocomplete.Root
      open
      inline
      items={props.items as Item[]}
      filter={null}
      value={props.query}
      onValueChange={props.onQueryChange}
      itemToStringValue={props.itemToString}
      autoHighlight="always"
      keepHighlight
    >
      {props.children}
    </Autocomplete.Root>
  );
}

export function CommandInput(props: { label: string; placeholder: string; describedBy?: string }) {
  return (
    <Autocomplete.InputGroup className="flex h-11 shrink-0 items-center gap-2.5 border-b border-border px-3.5">
      <Search aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      {/* The palette's content may load after the dialog opens, so the search takes focus as it mounts. */}
      <Autocomplete.Input
        autoFocus
        aria-label={props.label}
        aria-describedby={props.describedBy}
        placeholder={props.placeholder}
        className="h-full w-full min-w-0 bg-transparent text-sm pointer-coarse:text-base text-foreground outline-none placeholder:text-muted-foreground/80"
      />
    </Autocomplete.InputGroup>
  );
}

export function CommandList<Item>(props: { children: (item: Item) => ReactNode }) {
  return (
    <Autocomplete.List className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-1.5 scroll-py-1.5 empty:hidden">
      {props.children}
    </Autocomplete.List>
  );
}

/** One row: icon, label, where it lives and what it is. Enter or a click chooses it. */
export function CommandItem<Item>({
  className,
  ...props
}: Omit<ComponentProps<typeof Autocomplete.Item>, "className"> & {
  value: Item;
  className?: string;
}) {
  return (
    <Autocomplete.Item
      className={cn(
        "flex h-8 cursor-pointer items-center gap-2.5 rounded-md px-2 text-sm pointer-coarse:text-base text-foreground outline-none select-none data-highlighted:bg-brand-subtle [&_svg]:size-4 [&_svg]:shrink-0 [&_svg]:text-muted-foreground",
        className,
      )}
      {...props}
    />
  );
}

export function CommandEmpty(props: { children: ReactNode }) {
  return (
    <Autocomplete.Empty className="px-3.5 py-6 text-center text-sm text-muted-foreground empty:hidden">
      {props.children}
    </Autocomplete.Empty>
  );
}

/** The keys that work here, quietly, under the list. */
export function CommandFooter(props: { id?: string; children: ReactNode }) {
  return (
    <div
      id={props.id}
      className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-t border-border bg-muted/40 px-3.5 py-2 text-2xs text-muted-foreground"
    >
      {props.children}
    </div>
  );
}
