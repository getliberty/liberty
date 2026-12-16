/** A calendar day in UTC, as every list shows creation and expiry dates. */
export const day = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeZone: "UTC" });

/** The day of an RFC 3339 instant the server answered. */
export function dayOf(instant: string) {
  return day.format(new Date(instant));
}

const instant = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeStyle: "long",
  timeZone: "UTC",
});

/** The exact moment of an RFC 3339 instant, in UTC. */
export function exactInstant(at: string) {
  return instant.format(new Date(at));
}

const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
const units = [
  ["day", "d", 86_400_000],
  ["hour", "h", 3_600_000],
  ["minute", "m", 60_000],
] as const;

/** How long before `now` an RFC 3339 instant was. */
export function age(at: string, now: number) {
  const elapsed = now - Date.parse(at);
  for (const [unit, , size] of units) {
    if (elapsed >= size) return relative.format(-Math.floor(elapsed / size), unit);
  }
  return "just now";
}

/** Compact elapsed duration such as `"2s"`, `"4m"`, `"3h"`, or `"2d"`. */
export function compactDuration(elapsedMs: number): string {
  const clamped = Math.max(0, elapsedMs);
  for (const [, suffix, size] of units) {
    if (clamped >= size) return `${Math.floor(clamped / size)}${suffix}`;
  }
  return `${Math.floor(clamped / 1000)}s`;
}
