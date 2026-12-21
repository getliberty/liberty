import { Link } from "@tanstack/react-router";
import { Building, ChevronRight, FolderClosed, Search } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { rank, words } from "@/app/palette/fuzzy";
import {
  OrganizationLink,
  OrganizationName,
  useOrganizationNames,
} from "@/app/shell/organization-names";
import type { OrgSummary, ProjectSummary } from "@/generated/types.gen";
import { Ident } from "@/ui/ident";
import { Input } from "@/ui/input";
import { LoadMore, type Pagination } from "@/ui/load-more";
import { useCreation } from "@/ui/section-header";
import { Table, TableBody, TableCell, TableColumns, TableRow } from "@/ui/table";
import empty from "../../brand/illustrations/peak-empty.svg?no-inline";
import { PageHeading } from "./-feedback";

type Place = ProjectSummary | OrgSummary;

const headings = {
  Projects: ["Project", "Project ID", "Organization", ""],
  Organizations: ["Organization", "Organization ID", "Slug", ""],
} as const;

function indexPlace(place: Place, names: ReadonlyMap<string, string> | undefined) {
  const name = ("displayName" in place ? place.displayName : place.name) || place.id;
  const detail = "organizationId" in place ? place.organizationId : place.slug;
  const owner = "organizationId" in place ? names?.get(place.organizationId) : undefined;
  return { place, name, search: words(name, place.id, detail ?? undefined, owner) };
}

function useEntries(pages: readonly { result: readonly Place[] }[]) {
  const names = useOrganizationNames();
  return useMemo(
    () => pages.flatMap((page) => page.result.map((place) => indexPlace(place, names))),
    [pages, names],
  );
}

type DirectoryCreate = { label: string; description: string; form: ReactNode };

/** Index loaded pages once and use the same matcher as Go to. Never hide the next page. */
export function Directory(props: {
  title: keyof typeof headings;
  query: Pagination;
  pages: readonly { result: readonly Place[] }[];
  empty: ReactNode;
  create?: DirectoryCreate;
}) {
  const { title, query, pages, create } = props;
  const [filter, setFilter] = useState("");
  const creation = useCreation(create);
  const entries = useEntries(pages);
  const result = rank(entries, filter);

  const label = query.hasNextPage
    ? `Filter loaded ${title.toLowerCase()}`
    : `Filter ${title.toLowerCase()}`;
  return (
    <div className="grid min-w-0 gap-6">
      <DirectoryHeader
        title={title}
        count={result.length}
        capped={query.hasNextPage && !filter.trim()}
      >
        <div className="flex flex-wrap items-center gap-2">
          {(entries.length > 1 || filter) && (
            <div className="relative w-full sm:w-64">
              <Search
                aria-hidden
                className="pointer-events-none absolute top-2 left-2.5 size-4 text-muted-foreground"
              />
              <Input
                type="search"
                aria-label={label}
                placeholder={label}
                className="pl-9"
                value={filter}
                onChange={(event) => setFilter(event.currentTarget.value)}
              />
            </div>
          )}
          {creation.trigger}
        </div>
      </DirectoryHeader>
      {creation.panel}
      {entries.length === 0 ? (
        props.empty
      ) : (
        <div className="grid gap-3">
          {result.length ? (
            <Table stacked aria-label={title}>
              <TableColumns columns={headings[title]} />
              <TableBody>
                {result.map((entry) => (
                  <PlaceRow key={entry.place.id} {...entry} />
                ))}
              </TableBody>
            </Table>
          ) : (
            <div className="grid justify-items-center gap-3 py-6 text-center">
              <img src={empty} alt="" width="144" height="86" />
              <p className="text-muted-foreground">
                No matches in the {title.toLowerCase()} shown.
              </p>
              <button
                type="button"
                className="text-link cursor-pointer"
                onClick={() => setFilter("")}
              >
                Clear filter
              </button>
            </div>
          )}
          <LoadMore query={query} />
        </div>
      )}
    </div>
  );
}

function DirectoryHeader(props: {
  title: string;
  count: number;
  capped: boolean;
  children: ReactNode;
}) {
  return (
    <header className="flex flex-wrap items-center justify-between gap-4">
      <div className="flex items-center gap-2.5">
        <PageHeading>{props.title}</PageHeading>
        <span
          role="status"
          className="rounded-md bg-muted px-2 py-0.5 text-xs font-medium text-muted-foreground tabular-nums"
        >
          {props.count}
          {props.capped && "+"}
          <span className="sr-only"> {props.title.toLowerCase()} shown</span>
        </span>
      </div>
      {props.children}
    </header>
  );
}

function PlaceRow({ place, name }: ReturnType<typeof indexPlace>) {
  const project = "organizationId" in place;
  const columns = project ? headings.Projects : headings.Organizations;
  const Icon = project ? FolderClosed : Building;
  const target = project
    ? { to: "/projects/$projectId" as const, params: { projectId: place.id } }
    : { to: "/organizations/$orgId" as const, params: { orgId: place.id } };
  return (
    <TableRow className="group relative [&>td]:align-middle">
      <TableCell>
        <Link
          {...target}
          className="flex items-center gap-3 font-medium wrap-anywhere after:absolute after:inset-0 hover:text-primary"
        >
          <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-brand-subtle text-brand">
            <Icon aria-hidden className="size-4" />
          </span>
          {name}
        </Link>
      </TableCell>
      <TableCell mobileLabel={columns[1]}>
        <Ident
          className="relative"
          value={place.id}
          label={project ? "project id" : "organization id"}
        />
      </TableCell>
      <TableCell mobileLabel={columns[2]}>
        {project ? (
          <OrganizationLink
            id={place.organizationId}
            className="relative inline-flex items-center gap-2 text-[0.8125rem] text-muted-foreground hover:text-primary"
          >
            <Building aria-hidden className="size-3.5 shrink-0" />
            <span className="wrap-anywhere">
              <OrganizationName id={place.organizationId} />
            </span>
          </OrganizationLink>
        ) : (
          <span className="ident text-muted-foreground">{place.slug ?? "None"}</span>
        )}
      </TableCell>
      <TableCell className="row-indicator pointer-events-none w-px">
        <ChevronRight
          aria-hidden
          className="size-4 text-muted-foreground transition-transform duration-150 group-hover:translate-x-0.5"
        />
      </TableCell>
    </TableRow>
  );
}
