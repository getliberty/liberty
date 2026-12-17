import type { QueryClient } from "@tanstack/react-query";
import { Trash } from "lucide-react";
import { ConfirmedAction } from "@/features/confirm/confirmed-action";
import type { RoleLabel } from "@/features/me/role-options";
import { roleTitle } from "@/features/projects/roles";
import type { Client } from "@/generated/client";
import type { TokenRobot } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { clip } from "@/ui/clip";
import { dayOf } from "@/ui/dates";
import { DetailSection, Fact, Facts } from "@/ui/detail";
import { Ident } from "@/ui/ident";
import { deleteToken } from "./commands";

// Labels are free text: show at most this much of one.
const shownLabel = 120;

function RoleBadges(props: { names: readonly string[]; roles: readonly RoleLabel[] }) {
  return (
    <span className="flex flex-wrap gap-1">
      {props.names.map((name) => (
        <Badge key={name}>{roleTitle(props.roles, name)}</Badge>
      ))}
    </span>
  );
}

/** An API token in a list, never its secret: label, id and roles. */
export function TokenItem(props: { robot: TokenRobot; roles: readonly RoleLabel[] }) {
  const { robot } = props;
  return (
    <>
      <span className="truncate font-medium">{robot.label}</span>
      <span className="flex min-w-0 items-center gap-2">
        <code className="ident truncate text-muted-foreground">{robot.id}</code>
        <RoleBadges names={robot.roles} roles={props.roles} />
      </span>
    </>
  );
}

/** One API token, open, never its secret: label, roles, lifetime, and deletion. */
export function TokenDetail(props: {
  api: Client;
  queryClient: QueryClient;
  robot: TokenRobot;
  roles: readonly RoleLabel[];
  canDelete?: boolean;
}) {
  const { robot, canDelete = true } = props;
  return (
    <>
      <Facts>
        <Fact term="Label">
          <span className="wrap-anywhere">{clip(robot.label, shownLabel)}</span>
        </Fact>
        <Fact term="Token id">
          <Ident value={robot.id} label="token id" className="-ml-px" />
        </Fact>
        <Fact term="Roles">
          <RoleBadges names={robot.roles} roles={props.roles} />
        </Fact>
        <Fact term="Created">{dayOf(robot.createdAt)}</Fact>
        <Fact term="Expires">{robot.expiresAt ? dayOf(robot.expiresAt) : "Never"}</Fact>
      </Facts>
      {canDelete && (
        <DetailSection
          title="Delete token"
          description="Anything that uses this token loses access within seconds. Deleting asks you to type its id first."
        >
          <ConfirmedAction
            mutation={deleteToken(props.api, props.queryClient)}
            target={{ project: robot.project, robot: robot.id }}
            label="Delete"
            icon={Trash}
            title="Delete token"
            consequence={(question) => (
              <>
                Token <code>{question.subject}</code> stops working in project{" "}
                <code>{question.place}</code>. Anything that uses it loses access within seconds.
              </>
            )}
          />
        </DetailSection>
      )}
    </>
  );
}
