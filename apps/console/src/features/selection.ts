import type { Selection } from "@/ui/split-pane";

/** A list view's search: the id of the record it has open, if any. */
export type SelectionSearch = { selected?: string };

/**
 * Reads `?selected=` for a route's `validateSearch`. The router parses search values as JSON, so
 * an id that looks like a number arrives as one and is read back as its text. Anything else in
 * the address (empty, an object, a list) opens nothing: the list shows with no record open.
 */
export function selectionSearch(search: Record<string, unknown>): SelectionSearch {
  const { selected } = search;
  if (typeof selected === "string" && selected !== "") return { selected };
  if (typeof selected === "number" && Number.isFinite(selected)) return { selected: `${selected}` };
  return {};
}

/**
 * A list route's options for its selection: the search it reads, and no loader rerun when only
 * the selection changes (`stay`), so moving through a list never refetches it. Writes refresh
 * the lists through the query cache (`invalidateAfterWrite`), not through the loader.
 */
export const selectionRoute = {
  validateSearch: selectionSearch,
  shouldReload: ({ cause }: { cause: "preload" | "enter" | "stay" }) => cause !== "stay",
};

/** What a list route reads and writes to keep its selection in the address. */
type SelectionRoute = {
  useSearch: () => SelectionSearch;
  useNavigate: () => (options: {
    search: (previous: SelectionSearch) => SelectionSearch;
    replace: boolean;
  }) => Promise<void>;
};

/**
 * The open record of a list route, kept in its address: a reload or a shared link opens the same
 * record. Moving the selection replaces the history entry, so Back leaves the list instead of
 * stepping through every record the arrow keys passed.
 */
export function useSelection(route: SelectionRoute): Selection {
  const { selected } = route.useSearch();
  const navigate = route.useNavigate();
  return {
    selected,
    select: (id) =>
      navigate({ search: (previous) => ({ ...previous, selected: id }), replace: true }),
  };
}
