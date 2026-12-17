import { Globe, Lock } from "lucide-react";
import { Badge } from "@/ui/badge";
import { Field } from "@/ui/field";
import { Select } from "@/ui/select";
import { visibilities, visibilityTitles } from "./form";

/** The visibilities the server offers, and a mode it does not offer kept as it is. */
export function VisibilitySelect(props: { value: string; onChange: (visibility: string) => void }) {
  const offered = visibilities.find((option) => option === props.value);
  return (
    <Field label="Visibility" hint={offered && visibilityTitles[offered].hint}>
      {(control) => (
        <Select
          {...control}
          value={props.value}
          onChange={(event) => props.onChange(event.currentTarget.value)}
        >
          {!offered && <option value={props.value}>Keep {props.value}</option>}
          {visibilities.map((option) => (
            <option key={option} value={option}>
              {visibilityTitles[option].label}
            </option>
          ))}
        </Select>
      )}
    </Field>
  );
}

/** Who reads a dataset, at a glance: public stands out, since anyone can read it. */
export function VisibilityBadge({ mode }: { mode: string }) {
  if (mode === "public") {
    return (
      <Badge tone="warning">
        <Globe aria-hidden />
        public
      </Badge>
    );
  }
  return (
    <Badge>
      {mode === "private" && <Lock aria-hidden />}
      {mode}
    </Badge>
  );
}
