import { Plus, X } from "lucide-react";
import type { HookHeader } from "@/generated/types.gen";
import { Button, IconButton } from "@/ui/button";
import { Checkbox } from "@/ui/checkbox";
import { Field, FieldGroup, FieldRow, TextField } from "@/ui/field";
import { Input } from "@/ui/input";
import { Select } from "@/ui/select";
import { methods } from "./form";
import type { FieldsProps } from "./hook-fields";

/**
 * How a delivery is sent: method, API version, custom headers and the signing secret. `signed`
 * says whether the stored webhook already has a secret, which is never shown again.
 */
export function DeliveryFields(props: FieldsProps & { signed?: boolean }) {
  const { draft, errors, edit } = props;
  return (
    <>
      <FieldRow>
        <Field label="HTTP method">
          {(control) => (
            <Select
              {...control}
              value={draft.httpMethod}
              onChange={(event) => edit({ httpMethod: event.currentTarget.value })}
            >
              {methods.map((method) => (
                <option key={method} value={method}>
                  {method}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <TextField
          label="API version"
          error={errors.apiVersion}
          hint="Used to evaluate the filter and projection."
          code
          value={draft.apiVersion}
          onValueChange={(apiVersion) => edit({ apiVersion })}
        />
      </FieldRow>
      <HeaderFields
        headers={draft.headers}
        error={errors.headers}
        onChange={(headers) => edit({ headers })}
      />
      <TextField
        label={props.signed ? "New secret (optional)" : "Secret (optional)"}
        error={errors.secret}
        hint={
          props.signed
            ? "Deliveries are signed. Leave it empty to keep the secret; it is never shown again."
            : "Signs each delivery in the sanity-webhook-signature header. It is shown once."
        }
        type="password"
        disabled={draft.removeSecret}
        autoComplete="new-password"
        spellCheck={false}
        value={draft.secret}
        onValueChange={(secret) => edit({ secret })}
      />
      {props.signed && (
        <Checkbox
          checked={draft.removeSecret}
          onCheckedChange={(removeSecret) => edit({ removeSecret, secret: "" })}
        >
          Remove the secret: send deliveries unsigned
        </Checkbox>
      )}
    </>
  );
}

/** Custom headers added to every delivery, as name and value pairs. */
function HeaderFields(props: {
  headers: HookHeader[];
  error?: string;
  onChange: (headers: HookHeader[]) => void;
}) {
  const { headers } = props;
  const set = (index: number, change: Partial<HookHeader>) =>
    props.onChange(headers.map((header, at) => (at === index ? { ...header, ...change } : header)));
  return (
    <FieldGroup label="Headers (optional)" error={props.error}>
      {headers.map((header, index) => (
        <div
          // Headers have no identity of their own: a row is its position.
          // biome-ignore lint/suspicious/noArrayIndexKey: rows are edited in place, never reordered.
          key={index}
          className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] items-center gap-2"
        >
          <Input
            aria-label={`Header ${index + 1} name`}
            aria-invalid={Boolean(props.error)}
            value={header.name}
            placeholder="Authorization"
            autoComplete="off"
            spellCheck={false}
            className="font-mono"
            onChange={(event) => set(index, { name: event.currentTarget.value })}
          />
          <Input
            aria-label={`Header ${index + 1} value`}
            value={header.value}
            autoComplete="off"
            spellCheck={false}
            className="font-mono"
            onChange={(event) => set(index, { value: event.currentTarget.value })}
          />
          <IconButton
            size="icon"
            aria-label={`Remove header ${index + 1}`}
            onClick={() => props.onChange(headers.filter((_, at) => at !== index))}
          >
            <X aria-hidden />
          </IconButton>
        </div>
      ))}
      <Button
        variant="secondary"
        size="sm"
        className="justify-self-start"
        onClick={() => props.onChange([...headers, { name: "", value: "" }])}
      >
        <Plus aria-hidden />
        Add header
      </Button>
    </FieldGroup>
  );
}
