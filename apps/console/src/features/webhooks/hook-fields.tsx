import { Checkbox } from "@/ui/checkbox";
import { Field, FieldGroup, TextField } from "@/ui/field";
import { Select } from "@/ui/select";
import { everyDataset, type HookDraft, type HookErrors, triggers, triggerTitles } from "./form";

export type FieldsProps = {
  draft: HookDraft;
  errors: HookErrors;
  edit: (change: Partial<HookDraft>) => void;
};

/** What a webhook is called, where it sends and which changes in which dataset fire it. */
export function HookFields(props: FieldsProps & { datasets: readonly string[] }) {
  const { draft, errors, edit } = props;
  // A stored dataset the list no longer shows stays selectable.
  const datasets = [...new Set([...props.datasets, draft.dataset])].filter(
    (name) => name && name !== everyDataset,
  );
  return (
    <>
      <TextField
        label="Name"
        error={errors.name}
        value={draft.name}
        onValueChange={(name) => edit({ name })}
      />
      <TextField
        label="Description (optional)"
        value={draft.description}
        onValueChange={(description) => edit({ description })}
      />
      <TextField
        label="URL"
        error={errors.url}
        hint="Its host must resolve to public addresses, unless the operator allows the network."
        code
        placeholder="https://example.com/hooks/rebuild"
        value={draft.url}
        onValueChange={(url) => edit({ url })}
      />
      <Field label="Dataset" error={errors.dataset}>
        {(control) => (
          <Select
            {...control}
            value={draft.dataset}
            onChange={(event) => edit({ dataset: event.currentTarget.value })}
          >
            <option value={everyDataset}>Every dataset</option>
            {datasets.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <TriggerFields {...props} />
    </>
  );
}

/** Which changes fire the webhook, the documents it watches and what it sends. */
function TriggerFields({ draft, errors, edit }: FieldsProps) {
  return (
    <>
      <FieldGroup label="Trigger on" error={errors.on}>
        <div className="flex flex-wrap gap-4">
          {triggers.map((trigger) => (
            <Checkbox
              key={trigger}
              checked={draft.on.includes(trigger)}
              invalid={Boolean(errors.on)}
              onCheckedChange={(checked) =>
                edit({
                  on: triggers.filter((t) => (t === trigger ? checked : draft.on.includes(t))),
                })
              }
            >
              {triggerTitles[trigger]}
            </Checkbox>
          ))}
        </div>
      </FieldGroup>
      <TextField
        label="Filter (optional)"
        hint={'A GROQ filter, such as _type == "post". Empty: every document.'}
        code
        value={draft.filter}
        onValueChange={(filter) => edit({ filter })}
      />
      <TextField
        label="Projection (optional)"
        hint="A GROQ projection, such as {_id, title}. Empty: the whole document."
        code
        value={draft.projection}
        onValueChange={(projection) => edit({ projection })}
      />
      <FieldGroup label="Document scope">
        <div className="flex flex-wrap gap-4">
          <Checkbox
            checked={draft.includeDrafts}
            onCheckedChange={(includeDrafts) => edit({ includeDrafts })}
          >
            Include drafts
          </Checkbox>
          <Checkbox
            checked={draft.includeAllVersions}
            onCheckedChange={(includeAllVersions) => edit({ includeAllVersions })}
          >
            Include release versions
          </Checkbox>
        </div>
      </FieldGroup>
    </>
  );
}
