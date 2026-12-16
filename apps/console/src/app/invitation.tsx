import { useState } from "react";
import { Field } from "@/ui/field";
import { Input } from "@/ui/input";
import { Password } from "./password";

export default function Invitation({ project, signup }: { project: boolean; signup?: boolean }) {
  const [creating, create] = useState(signup ?? false);
  return (
    <>
      <Field
        label="Invitation code"
        hint={
          project
            ? "Use your existing Liberty account."
            : "Paste the one-time code from your invitation."
        }
      >
        {(control) => (
          <Input
            {...control}
            name="invitationCode"
            type="password"
            autoComplete="one-time-code"
            spellCheck={false}
            required
          />
        )}
      </Field>
      {!project && (
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            className="size-4"
            name="createAccount"
            checked={creating}
            onChange={(e) => create(e.target.checked)}
          />
          Create a new administrator account
        </label>
      )}
      <Password key={String(creating)} signup={creating} />
    </>
  );
}
