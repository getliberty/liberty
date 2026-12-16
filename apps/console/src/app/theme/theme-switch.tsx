import type { LucideIcon } from "lucide-react";
import { cn } from "@/ui/cn";
import { FieldGroup } from "@/ui/field";
import { useTheme } from "./context";
import { type ThemePreference, themePreferences } from "./preference";

const labels = { system: "System", light: "Light", dark: "Dark" } satisfies Record<
  ThemePreference,
  string
>;

/**
 * Light, dark or the system theme, as three native radio buttons: arrow keys move between
 * them and the choice is kept in this browser. No overlay, so it costs the sign-in page nothing.
 */
export function ThemeSwitch({ icons }: { icons?: Record<ThemePreference, LucideIcon> }) {
  const { preference, persistent, choose } = useTheme();
  return (
    <FieldGroup
      label="Theme"
      srOnlyLabel
      className="inline-flex items-center rounded-md border border-border bg-card p-0.5"
      title={
        persistent
          ? undefined
          : "This browser blocks storage, so the choice lasts until you reload."
      }
    >
      {themePreferences.map((option) => {
        const label = labels[option];
        const Icon = icons?.[option];
        return (
          <label
            key={option}
            title={label}
            className={cn(
              Icon ? "size-6.5" : "h-7 px-2.5 text-xs font-medium",
              "flex cursor-pointer items-center justify-center rounded-sm text-muted-foreground transition-colors duration-150 hover:text-foreground has-checked:bg-accent has-checked:text-foreground has-focus-visible:outline-2 has-focus-visible:outline-ring",
            )}
          >
            <input
              type="radio"
              name="liberty-theme"
              value={option}
              checked={preference === option}
              onChange={() => choose(option)}
              className="sr-only"
            />
            {Icon && <Icon aria-hidden className="size-3.5" />}
            <span className={Icon ? "sr-only" : undefined}>{label}</span>
          </label>
        );
      })}
    </FieldGroup>
  );
}
