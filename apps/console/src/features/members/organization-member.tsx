import type { QueryClient } from "@tanstack/react-query";
import type { Ceiling } from "@/features/me/ceiling";
import type { Client } from "@/generated/client";
import type { OrgMemberListed } from "@/generated/types.gen";
import { removeOrganizationMemberMutation, setOrganizationRoleMutation } from "./change";
import { MemberDetail } from "./member-detail";
import { RoleChange } from "./role-change";

/**
 * The roles to offer an organization member: the server names organization roles only as the ones
 * your ceiling admits, so the member's current role joins them when it is above yours.
 */
export function organizationRoles(ceiling: Ceiling, current: string) {
  return [...new Set([...ceiling, current])].map((name) => ({ name, title: name }));
}

/** A member of an organization, open, with their organization role. */
export function OrganizationMemberDetail(props: {
  api: Client;
  queryClient: QueryClient;
  organization: string;
  member: OrgMemberListed;
  ceiling: Ceiling;
  canSetRole?: boolean;
  canRemove?: boolean;
}) {
  const { member, organization, canSetRole = true, canRemove = true } = props;
  return (
    <MemberDetail
      user={member.userId}
      email={member.email}
      roleTitle={member.roleName}
      removal={removeOrganizationMemberMutation(props.api, props.queryClient)}
      target={{ organization, user: member.userId }}
      canRemove={canRemove}
      roleChange={
        canSetRole ? (
          <RoleChange
            member={member}
            roles={organizationRoles(props.ceiling, member.roleName)}
            ceiling={props.ceiling}
            mutation={setOrganizationRoleMutation(props.api, props.queryClient)}
            input={(role) => ({ organization, user: member.userId, role })}
          />
        ) : undefined
      }
      removing="Ends their organization role and asks you to type their id first. An organization always keeps at least one administrator."
      consequence={(question) => (
        <>
          <code>{question.subject}</code> leaves organization <code>{question.place}</code>. Their
          project memberships stay; they would need to be added again.
        </>
      )}
    />
  );
}
