import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Users } from "lucide-react";
import { useEffect, useState, useTransition } from "react";
import { hasInstanceAccess, useStanding } from "@/app/shell/section-access";
import { requireInstanceAdmin } from "@/features/me/queries";
import { PeopleList } from "@/features/members/people-list";
import { selectionRoute, useSelection } from "@/features/selection";
import { AccountDetail, adminRole, profile } from "@/features/users/account";
import { AdministratorInvitation, EditName } from "@/features/users/actions";
import { searchError, users } from "@/features/users/directory";
import { EmptyState } from "@/ui/empty-state";
import { useCreation } from "@/ui/section-header";
import { PageHeading, Unavailable } from "./-feedback";

export const Route = createFileRoute("/users")({
  ...selectionRoute,
  loader: ({ context }) => requireInstanceAdmin(context),
  notFoundComponent: Unavailable,
  component: UsersPage,
});

function UsersPage() {
  const standing = useStanding();
  return hasInstanceAccess(standing) ? <Directory /> : <Unavailable />;
}

function Directory() {
  const { api } = Route.useRouteContext();
  const selection = useSelection(Route);
  const invitation = useCreation({
    label: "Invite administrator",
    description:
      "Accepting gives access to all accounts, runtime telemetry and management activity. Project and organization memberships are separate.",
    form: <AdministratorInvitation />,
  });
  const [search, setSearch] = useState("");
  const [role, setRole] = useState("");
  const [term, setTerm] = useState("");
  const [pending, transition] = useTransition();
  const error = searchError(search.trim());
  useEffect(() => {
    if (error) return;
    const timer = setTimeout(() => transition(() => setTerm(search.trim())), 220);
    return () => clearTimeout(timer);
  }, [error, search]);
  const query = useSuspenseInfiniteQuery(users(api, term, role === adminRole));
  return (
    <section className="grid min-w-0 gap-6" aria-busy={pending}>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="grid gap-1">
          <PageHeading>Users</PageHeading>
          <p className="text-sm text-muted-foreground">
            Accounts on this instance and their direct memberships.
          </p>
        </div>
        {invitation.trigger}
      </header>
      {invitation.panel}
      <PeopleList
        query={query}
        pages={query.data.pages}
        label="Users"
        selection={selection}
        person={profile}
        filters={{
          search,
          error,
          setSearch,
          role,
          setRole: (next) => transition(() => setRole(next)),
          roles: [adminRole],
        }}
        renderDetail={(user) => (
          <>
            <AccountDetail user={user} />
            <EditName key={user.userId} account={user} />
          </>
        )}
        empty={<EmptyState icon={Users} title="No users found" />}
      />
    </section>
  );
}
