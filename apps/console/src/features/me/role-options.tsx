import { Field } from "@/ui/field";
import { Select } from "@/ui/select";
import type { Ceiling } from "./ceiling";

export type RoleLabel = { name: string; title: string };

/** A select's roles; one above your own stays listed but cannot be chosen. */
export function RoleOptions(props: { roles: readonly RoleLabel[]; ceiling: Ceiling }) {
  return props.roles.map(({ name, title }) => {
    const above = !props.ceiling.has(name);
    return (
      <option key={name} value={name} disabled={above}>
        {above ? `${title} (above your role)` : title}
      </option>
    );
  });
}

/** What the unavailable roles mean, as a role field's hint. */
export function ceilingHint(ceiling: Ceiling) {
  return ceiling.size
    ? "Roles above your own cannot be chosen. The server checks every change again."
    : "Your roles here let you assign none; the server refuses a change.";
}

/** A form's role to assign: none chosen at first, and the hint saying why some cannot be chosen. */
export function RoleField(props: {
  value: string;
  error?: string;
  roles: readonly RoleLabel[];
  ceiling: Ceiling;
  onChange: (role: string) => void;
}) {
  return (
    <Field label="Role" error={props.error} hint={ceilingHint(props.ceiling)}>
      {(control) => (
        <Select
          {...control}
          value={props.value}
          onChange={(event) => props.onChange(event.currentTarget.value)}
        >
          <option value="">Choose a role</option>
          <RoleOptions roles={props.roles} ceiling={props.ceiling} />
        </Select>
      )}
    </Field>
  );
}
