import { ChevronRight, Search } from "lucide-react";
import { type ReactNode, useId, useMemo, useState } from "react";
import { rank, words } from "@/app/palette/fuzzy";
import { Button } from "@/ui/button";
import { FieldError } from "@/ui/field";
import { Input } from "@/ui/input";
import { LoadMore, type Pagination } from "@/ui/load-more";
import { Select } from "@/ui/select";
import { type Selection, SplitPane } from "@/ui/split-pane";

type Person = {
  id: string;
  name?: string | null;
  email?: string | null;
  role: string;
  secondary?: string;
  status?: string;
};

type Filters = {
  error?: string;
  search: string;
  setSearch: (q: string) => void;
  role: string;
  setRole: (role: string) => void;
  roles: readonly string[];
};

type PeopleProps<T> = {
  query?: Pagination;
  pages: readonly { result: readonly T[] }[];
  selection: Selection;
  label: string;
  person: (item: T) => Person;
  renderDetail: (item: T) => ReactNode;
  empty: ReactNode;
  /** Supply both filters for a server-filtered directory. Otherwise search loaded pages only. */
  filters?: Filters;
  filterLabel?: string;
};

function personName(person: Person) {
  return person.name?.trim() || person.email || person.id;
}

function usePeople<T>({ person, pages, filters }: PeopleProps<T>) {
  const [search, setSearch] = useState("");
  const [role, setRole] = useState("");
  const items = useMemo(
    () =>
      pages.flatMap((page) =>
        page.result.map((item) => {
          const profile = person(item);
          return {
            item,
            profile,
            search: words(
              profile.name ?? undefined,
              profile.email ?? undefined,
              profile.id,
              profile.role,
            ),
          };
        }),
      ),
    [person, pages],
  );
  const roles = useMemo(
    () => [...new Set(items.map(({ profile }) => profile.role))].sort(),
    [items],
  );
  const local = { search, setSearch, role: roles.includes(role) ? role : "", setRole, roles };
  const matched = filters
    ? items
    : rank(local.role ? items.filter(({ profile }) => profile.role === local.role) : items, search);
  return { matched, filters: filters ?? { ...local, roles: roles.length > 1 ? roles : [] } };
}

/** The list fills the workspace until a person is selected. Keep pagination reachable even when
 * a local filter returns no matches, and keep the search mounted for empty server responses. */
export function PeopleList<T>(props: PeopleProps<T>) {
  const { query, selection, label } = props;
  const { matched, filters } = usePeople(props);
  if (query?.error) throw query.error;
  const filtered = filters.search.length > 0 || filters.role !== "";
  const localPages = !props.filters && query?.hasNextPage === true;
  if (!props.filters && !filtered && !matched.length) return props.empty;
  function reset() {
    filters.setSearch("");
    filters.setRole("");
  }
  return (
    <div className="grid min-w-0 grid-cols-1 gap-3">
      <Toolbar
        label={label}
        filterLabel={props.filterLabel ?? "Role"}
        localPages={localPages}
        filters={filters}
        count={matched.length}
        selection={selection}
        more={query?.hasNextPage}
      />
      {matched.length ? (
        <SplitPane
          expandList
          query={query}
          pages={[{ result: matched }]}
          label={label}
          idOf={({ profile }) => profile.id}
          titleOf={({ profile }) => personName(profile)}
          selection={selection}
          empty={props.empty}
          renderItem={({ profile }) => <PersonRow person={profile} />}
          renderDetail={({ item }) => props.renderDetail(item)}
        />
      ) : filtered ? (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border px-4 py-5 text-sm text-muted-foreground">
            <p>{localPages ? "No matches in the people loaded so far." : "No matches."}</p>
            <Button variant="secondary" size="sm" onClick={reset}>
              Clear filters
            </Button>
          </div>
          {query && <LoadMore query={query} />}
        </>
      ) : (
        props.empty
      )}
    </div>
  );
}

function Toolbar({
  label,
  filterLabel,
  localPages,
  filters,
  count,
  selection,
  more,
}: {
  label: string;
  filterLabel: string;
  localPages: boolean;
  filters: Filters;
  count: number;
  selection: Selection;
  more?: boolean;
}) {
  const errorId = useId();
  const prompt = `Search ${localPages ? "loaded " : ""}${label.toLowerCase()}`;
  function change(set: (text: string) => void, text: string) {
    if (selection.selected !== undefined) selection.select(undefined);
    set(text);
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="relative min-w-0 flex-1 basis-52 sm:max-w-sm">
        <Search
          aria-hidden
          className="pointer-events-none absolute top-2.5 left-3 size-4 text-muted-foreground"
        />
        <Input
          type="search"
          aria-label={prompt}
          aria-invalid={Boolean(filters.error)}
          aria-describedby={filters.error ? errorId : undefined}
          placeholder={prompt}
          className="pl-9"
          value={filters.search}
          onChange={(e) => change(filters.setSearch, e.currentTarget.value)}
        />
        <FieldError id={errorId} error={filters.error} />
      </div>
      {(filters.roles.length > 0 || filters.role !== "") && (
        <Select
          className="w-auto max-w-full sm:max-w-52"
          aria-label={filterLabel}
          value={filters.role}
          onChange={(e) => change(filters.setRole, e.currentTarget.value)}
        >
          <option value="">
            All {filterLabel.toLowerCase()}
            {filterLabel.endsWith("s") ? "es" : "s"}
          </option>
          {filters.roles.map((role) => (
            <option key={role} value={role}>
              {role}
            </option>
          ))}
        </Select>
      )}
      <span role="status" className="ml-auto text-xs tabular-nums text-muted-foreground">
        {count} {more ? "loaded" : "shown"}
      </span>
    </div>
  );
}

/** Use only the fields this viewer received. The compact layout also fits an open inspector. */
function PersonRow({ person }: { person: Person }) {
  const title = personName(person);
  const subtitle =
    person.email && person.email !== title
      ? person.email
      : person.id !== title
        ? person.id
        : undefined;
  return (
    <div className="@container min-w-0">
      <div className="flex min-h-10 items-center gap-3 py-0.5">
        <span
          aria-hidden
          className="hidden size-8 shrink-0 place-items-center rounded-full bg-muted font-medium text-muted-foreground ring-1 ring-border @xs:grid"
        >
          {Array.from(title)[0]?.toUpperCase()}
        </span>
        <span className="grid min-w-0 flex-1 grid-cols-1 gap-0.5">
          <span className="truncate font-medium" title={title}>
            {title}
          </span>
          {subtitle && (
            <span className="truncate text-xs text-muted-foreground" title={subtitle}>
              {subtitle}
            </span>
          )}
        </span>
        {person.secondary && (
          <span className="hidden w-48 max-w-[32%] truncate text-xs text-muted-foreground @xl:block">
            {person.secondary}
          </span>
        )}
        <span className="grid min-w-0 max-w-[42%] grid-cols-1 justify-items-end gap-0.5 @xl:w-40 @xl:justify-items-start">
          <span className="max-w-full truncate text-foreground" title={person.role}>
            {person.role}
          </span>
          {person.status && (
            <span className="truncate text-xs text-muted-foreground">{person.status}</span>
          )}
        </span>
        <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden />
      </div>
    </div>
  );
}
