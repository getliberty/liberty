import "./styles/table.css";
import type { ComponentProps, ReactNode } from "react";
import { Alert } from "./alert";
import { cn } from "./cn";
import { Skeleton } from "./skeleton";

/** Narrow tables scroll by default. Stacked tables lead with a name, then labelled values. */
export function Table({
  className,
  stacked,
  ...props
}: ComponentProps<"table"> & { stacked?: boolean }) {
  return (
    <div
      className={cn(
        "overflow-x-auto rounded-lg border border-border bg-card shadow-raised",
        stacked && "stacked-table",
      )}
    >
      <table className={cn("w-full border-collapse text-left text-sm", className)} {...props} />
    </div>
  );
}

export function TableHeader(props: { children: ReactNode }) {
  return (
    <thead className="border-b border-border bg-muted/60 text-[0.8125rem] text-muted-foreground">
      <tr>{props.children}</tr>
    </thead>
  );
}

export function TableHead({ className, ...props }: ComponentProps<"th">) {
  return (
    <th
      scope="col"
      className={cn("h-9 px-3 font-medium whitespace-nowrap first:pl-4 last:pr-4", className)}
      {...props}
    />
  );
}

export function TableBody(props: { children: ReactNode }) {
  return (
    <tbody className="[&>tr:not(:last-child)]:border-b [&>tr]:border-border">
      {props.children}
    </tbody>
  );
}

export function TableRow({ className, ...props }: ComponentProps<"tr">) {
  return (
    <tr className={cn("align-top transition-colors hover:bg-muted/40", className)} {...props} />
  );
}

/** Repeat the column heading visually when stacked. Screen readers use the original th. */
export function TableCell({
  className,
  mobileLabel,
  children,
  ...props
}: ComponentProps<"td"> & { mobileLabel?: string }) {
  return (
    <td className={cn("px-3 py-2.5 first:pl-4 last:pr-4", className)} {...props}>
      {mobileLabel && (
        <span aria-hidden className="mobile-label hidden text-xs text-muted-foreground">
          {mobileLabel}
        </span>
      )}
      {children}
    </td>
  );
}

/** A full-width row under a record: an inline form, a notice or an error about it. */
export function TableDetail(props: { colSpan: number; children: ReactNode }) {
  return (
    <tr className="!border-t-0">
      <td colSpan={props.colSpan} className="px-4 pt-0 pb-3">
        {props.children}
      </td>
    </tr>
  );
}

/** Placeholder rows while a list loads, announced once as loading. */
export function TableSkeleton(props: { columns: number; rows?: number }) {
  return (
    <tbody aria-busy="true">
      {Array.from({ length: props.rows ?? 3 }, (_, row) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: placeholder rows have no identity.
        <tr key={row} className="border-b border-border last:border-b-0">
          {Array.from({ length: props.columns }, (_, column) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: placeholder cells have no identity.
            <td key={column} className="px-3 py-3 first:pl-4 last:pr-4">
              <Skeleton className={column === 0 ? "h-4 w-40" : "h-4 w-20"} />
            </td>
          ))}
        </tr>
      ))}
    </tbody>
  );
}

/** A failure or refusal about one record, under it. */
export function TableNotice(props: { colSpan: number; children: ReactNode }) {
  return (
    <TableDetail colSpan={props.colSpan}>
      <Alert tone="destructive" role="alert">
        {props.children}
      </Alert>
    </TableDetail>
  );
}

/** A record's actions, aligned to the end of its row. */
export function TableActions(props: { children: ReactNode }) {
  return (
    <TableCell className="w-px whitespace-nowrap">
      <div className="flex justify-end gap-1">{props.children}</div>
    </TableCell>
  );
}

/** The heading row from column names; an empty name is the actions column, named for screen readers. */
export function TableColumns(props: { columns: readonly string[] }) {
  return (
    <TableHeader>
      {props.columns.map((column) => (
        <TableHead key={column || "actions"}>
          {column || <span className="sr-only">Actions</span>}
        </TableHead>
      ))}
    </TableHeader>
  );
}
