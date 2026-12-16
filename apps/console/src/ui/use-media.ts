import { useSyncExternalStore } from "react";

/**
 * Whether a media query matches now, following the window as it changes. Before the page has a
 * window (static rendering), `otherwise` stands in.
 */
export function useMedia(query: string, otherwise: boolean) {
  return useSyncExternalStore(
    (changed) => {
      const list = matchMedia(query);
      list.addEventListener("change", changed);
      return () => list.removeEventListener("change", changed);
    },
    () => matchMedia(query).matches,
    () => otherwise,
  );
}
