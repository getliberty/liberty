import { exactInstant } from "@/ui/dates";
import { DetailSection, Fact, Facts } from "@/ui/detail";
import { Ident } from "@/ui/ident";
import type { Account } from "./directory";

export const adminRole = "Instance administrator";

function memberships(account: Account) {
  const { organizationCount: orgs, projectCount: projects } = account;
  if (!orgs && !projects) return "No memberships";
  return [
    orgs && `${orgs} organization${orgs === 1 ? "" : "s"}`,
    projects && `${projects} project${projects === 1 ? "" : "s"}`,
  ]
    .filter(Boolean)
    .join(" · ");
}

export function profile(user: Account) {
  return {
    id: user.userId,
    name: user.name,
    email: user.email,
    role: user.instanceAdmin ? adminRole : "User",
    status: user.disabledAt ? "Disabled" : "Active",
    secondary: memberships(user),
  };
}

export function AccountDetail({ user }: { user: Account }) {
  const account = profile(user);
  return (
    <>
      <Facts>
        <Fact term="User ID">
          <Ident value={account.id} label="user ID" />
        </Fact>
        <Fact term="Email">
          <span className="wrap-anywhere">{account.email}</span>
        </Fact>
        <Fact term="Created">{exactInstant(user.createdAt)}</Fact>
        {user.disabledAt && <Fact term="Disabled">{exactInstant(user.disabledAt)}</Fact>}
        <Fact term="Memberships">{account.secondary}</Fact>
      </Facts>
      <DetailSection
        title="Instance access"
        description="Use the operator CLI to revoke instance access. Project and organization roles are separate."
      >
        <Facts>
          <Fact term="Role">{account.role}</Fact>
          {user.grantedBy && (
            <Fact term="Granted by">
              <span className="wrap-anywhere">{user.grantedBy}</span>
            </Fact>
          )}
          {user.grantedAt && <Fact term="Granted">{exactInstant(user.grantedAt)}</Fact>}
        </Facts>
      </DetailSection>
    </>
  );
}
