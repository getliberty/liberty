import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import type { Ceiling } from "@/features/me/ceiling";
import { ceilingHint, type RoleLabel, RoleOptions } from "@/features/me/role-options";
import { PlanSummary } from "@/features/plan";
import { plannedOf, writeMessage } from "@/features/writes";
import { Button } from "@/ui/button";
import { FormStatus } from "@/ui/form-status";
import { Select } from "@/ui/select";
import type { Member, RoleMutation } from "./change";

/** Choose another role, review the planned change, then apply it. */
export function RoleChange<I>(props: {
  member: Member;
  roles: readonly RoleLabel[];
  ceiling: Ceiling;
  mutation: RoleMutation<I>;
  input: (role: string) => I;
}) {
  const { member } = props;
  const [role, setRole] = useState(member.roleName);
  const change = useMutation(props.mutation);
  const planned = plannedOf(change.data);
  return (
    <form
      noValidate
      className="grid gap-2"
      aria-label={`Role of ${member.userId}`}
      onSubmit={(event) => {
        event.preventDefault();
        change.mutate({ input: props.input(role), dryRun: !planned });
      }}
    >
      <div className="flex flex-wrap items-center gap-2">
        <div className="min-w-40 flex-1">
          <Select
            aria-label="Role"
            value={role}
            onChange={(event) => {
              setRole(event.currentTarget.value);
              // Another role invalidates the reviewed plan.
              change.reset();
            }}
          >
            <RoleOptions roles={props.roles} ceiling={props.ceiling} />
          </Select>
        </div>
        <Button
          type="submit"
          variant={planned ? "primary" : "secondary"}
          size="sm"
          disabled={change.isPending || role === member.roleName}
        >
          {planned ? "Apply role change" : "Review role change"}
        </Button>
        {planned && (
          <Button variant="ghost" size="sm" onClick={() => change.reset()}>
            Edit
          </Button>
        )}
      </div>
      <span className="text-xs text-muted-foreground">{ceilingHint(props.ceiling)}</span>
      {planned && <PlanSummary plan={planned} />}
      <FormStatus failure={change.isError && writeMessage(change.error)} />
    </form>
  );
}
