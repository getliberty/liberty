import { useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Building } from "lucide-react";
import { hasInstanceAccess, useStanding } from "@/app/shell/section-access";
import { CreateOrganizationForm } from "@/features/organizations/crud";
import { organizations } from "@/features/organizations/queries";
import { EmptyState } from "@/ui/empty-state";
import { Directory } from "./-directory";

export const Route = createFileRoute("/organizations/")({
  loader: async ({ context }) => {
    await context.queryClient.fetchInfiniteQuery(organizations(context.api));
  },
  component: OrganizationDirectory,
});

function OrganizationDirectory() {
  const { api, queryClient } = Route.useRouteContext();
  const query = useSuspenseInfiniteQuery(organizations(api));
  const standing = useStanding();
  const isInstanceAdmin = hasInstanceAccess(standing);
  return (
    <Directory
      title="Organizations"
      query={query}
      pages={query.data.pages}
      create={
        isInstanceAdmin
          ? {
              label: "New organization",
              description:
                "Review the change first. Only instance administrators can create organizations.",
              form: <CreateOrganizationForm api={api} queryClient={queryClient} />,
            }
          : undefined
      }
      empty={
        <EmptyState icon={Building} title="No organizations are visible.">
          Console access alone does not grant an organization role. Projects you belong to still
          name their organization.
        </EmptyState>
      }
    />
  );
}
