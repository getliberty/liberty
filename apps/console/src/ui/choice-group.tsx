import { moveTo } from "./list-box";
import "./styles/choices.css";

/** Single selection. Arrows move focus and selection together, including at the ends. */
export function ChoiceGroup<T extends string>(props: {
  label: string;
  options: readonly { id: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
}) {
  return (
    <fieldset aria-label={props.label} className="choices">
      {props.options.map((item, index) => (
        <button
          key={item.id}
          type="button"
          aria-pressed={props.value === item.id}
          onClick={() => props.onChange(item.id)}
          onKeyDown={(event) => {
            if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
            const next = moveTo(event.key, index, props.options.length, "horizontal");
            if (next === undefined) return;
            event.preventDefault();
            const target = event.currentTarget.parentElement?.children[next];
            if (target instanceof HTMLButtonElement) {
              target.focus();
              target.click();
            }
          }}
        >
          {item.label}
        </button>
      ))}
    </fieldset>
  );
}
