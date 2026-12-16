import { Field } from "@/ui/field";
import { Input } from "@/ui/input";

export function Password({ signup = false }: { signup?: boolean }) {
  return (
    <Field
      label={signup ? "Choose a password" : "Password"}
      hint={signup ? "Use a long, unique passphrase." : undefined}
    >
      {(control) => (
        <Input
          {...control}
          type="password"
          name="password"
          autoComplete={signup ? "new-password" : "current-password"}
          required
        />
      )}
    </Field>
  );
}
