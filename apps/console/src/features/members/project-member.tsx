import type { QueryClient } from "@tanstack/react-query";
import type { Ceiling } from "@/features/me/ceiling";
import { roleTitle } from "@/features/projects/roles";
import type { Client } from "@/generated/client";
import type { MemberListed, RoleBuiltinRole } from "@/generated/types.gen";
import { removeMutation, setRoleMutation } from "./change";
import { MemberDetail } from "./member-detail";
import { RoleChange } from "./role-change";

/** A direct project member, open, with the project's role titles. */
export function ProjectMemberDetail(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  member: MemberListed;
  roles: RoleBuiltinRole[];
  ceiling: Ceiling;
  canSetRole?: boolean;
  canRemove?: boolean;
}) {
  const { member, project, canSetRole = true, canRemove = true } = props;
  return (
    <MemberDetail
      user={member.userId}
      email={member.email}
      roleTitle={roleTitle(props.roles, member.roleName)}
      removal={removeMutation(props.api, props.queryClient)}
      target={{ project, user: member.userId }}
      canRemove={canRemove}
      roleChange={
        canSetRole ? (
          <RoleChange
            member={member}
            roles={props.roles}
            ceiling={props.ceiling}
            mutation={setRoleMutation(props.api, props.queryClient)}
            input={(role) => ({ project, user: member.userId, role })}
          />
        ) : undefined
      }
      removing="Ends their direct access to this project and asks you to type their id first. A project always keeps at least one direct administrator."
      consequence={(question) => (
        <>
          <code>{question.subject}</code> loses their direct access to project{" "}
          <code>{question.place}</code>. They would need to be added again.
        </>
      )}
    />
  );
}
