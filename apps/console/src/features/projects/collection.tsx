import type { ReactNode } from "react";
import { LoadMore, type Pagination } from "@/ui/load-more";
import { Table, TableBody, TableColumns } from "@/ui/table";

/** A paged list as a table: its column headings, its rows, and more pages on request. */
export function Collection<T>({
  query,
  pages,
  label,
  columns,
  stacked,
  empty,
  render,
}: {
  query: Pagination;
  pages: { result: T[] }[];
  /** What the table lists, for assistive tech. */
  label: string;
  /** Column headings; an empty heading is announced as "Actions". */
  columns: readonly string[];
  stacked?: boolean;
  empty: ReactNode;
  render: (item: T) => ReactNode;
}) {
  if (query.error) throw query.error;
  if (!pages[0]?.result.length) return empty;
  return (
    <div className="grid gap-3">
      <Table aria-label={label} stacked={stacked}>
        <TableColumns columns={columns} />
        <TableBody>{pages.map((page) => page.result.map(render))}</TableBody>
      </Table>
      <LoadMore query={query} />
    </div>
  );
}
