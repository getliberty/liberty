import { useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { createContext, type ReactNode, useContext, useMemo } from "react";
import { useCurrentStanding } from "@/features/me/queries";
import { organizations } from "@/features/organizations/queries";
import type { Client } from "@/generated/client";
import { Skeleton } from "@/ui/skeleton";
import { organizationOverview } from "./sections";

type Names = ReadonlyMap<string, string>;
const Readable = createContext<ReadonlySet<string>>(new Set());
const Directory = createContext<Names | undefined>(undefined);

/** One bounded list shared with the directory and palette. Never query each project’s owner. */
export function OrganizationNames({ api, children }: { api: Client; children: ReactNode }) {
  const standing = useCurrentStanding(api);
  const readable = useMemo(
    () =>
      new Set(
        standing.data?.result.organizations
          .filter((org) => org.reads.includes(organizationOverview.read))
          .map((org) => org.organization),
      ),
    [standing.data],
  );
  const query = useInfiniteQuery({
    ...organizations(api),
    throwOnError: false,
    retryOnMount: false,
  });
  const names = useMemo(() => {
    if (query.isPending) return undefined;
    const index = new Map<string, string>();
    for (const page of query.data?.pages ?? []) {
      for (const row of page.result) index.set(row.id, row.name || row.id);
    }
    return index;
  }, [query.data, query.isPending]);
  return (
    <Directory value={names}>
      {query.isError && (
        <Retry onRetry={() => query.refetch()}>Organization names could not refresh.</Retry>
      )}
      {standing.isError && (
        <Retry onRetry={() => standing.refetch()}>
          Permissions could not refresh. Editing is unavailable.
        </Retry>
      )}
      <Readable value={readable}>{children}</Readable>
    </Directory>
  );
}

function Retry({ onRetry, children }: { onRetry: () => void; children: string }) {
  return (
    <p role="status" className="bg-warning-subtle px-4 py-2 text-sm text-warning">
      {children}{" "}
      <button type="button" className="cursor-pointer underline" onClick={onRetry}>
        Retry
      </button>
    </p>
  );
}

export function useOrganizationNames() {
  return useContext(Directory);
}

/** A project can name its organization without granting access to it. */
export function OrganizationLink({
  id,
  className,
  children,
}: {
  id: string;
  className: string;
  children?: ReactNode;
}) {
  const allowed = useContext(Readable).has(id);
  const label = children ?? <OrganizationName id={id} />;
  return allowed ? (
    <Link to={organizationOverview.to} params={{ orgId: id }} className={className}>
      {label}
    </Link>
  ) : (
    <span className={className}>{label}</span>
  );
}

/** Reserve one line until the shared list resolves. A project may expose only the ID. */
export function OrganizationName({ id }: { id: string }) {
  const names = useOrganizationNames();
  if (!names)
    return (
      <>
        <span className="sr-only">{id}</span>
        <Skeleton className="h-3 w-20" />
      </>
    );
  return names.get(id) || id;
}
