import { useEffect, useState } from "react";

type Loaded<Content> =
  { kind: "pending" } | { kind: "ready"; Content: Content } | { kind: "failed" };

export function useOnDemand<Content>(open: boolean, load: () => Promise<{ default: Content }>) {
  const [loaded, setLoaded] = useState<Loaded<Content>>({ kind: "pending" });
  const ready = loaded.kind === "ready";
  useEffect(() => {
    if (!open || ready) return;
    let current = true;
    load().then(
      (module) => {
        if (current) setLoaded({ kind: "ready", Content: module.default });
      },
      // Shown by the caller; opening it again tries again.
      () => {
        if (current) setLoaded({ kind: "failed" });
      },
    );
    return () => {
      current = false;
    };
  }, [open, ready, load]);
  return loaded;
}
