import { useEffect, useLayoutEffect, useRef, useState } from "react";

/** Whether the last copy worked: a blocked clipboard is reported, never ignored. */
export type CopyState = "idle" | "copied" | "failed";

/** Only the latest attempt for the visible value may update the feedback. */
export function useCopy(text: string) {
  const [state, setState] = useState<CopyState>("idle");
  const attempt = useRef<{ text: string } | null>(null);

  useLayoutEffect(() => {
    if (attempt.current && attempt.current.text !== text) {
      attempt.current = null;
      setState("idle");
    }
  }, [text]);
  useEffect(() => {
    if (state !== "copied") return;
    const reset = setTimeout(() => setState("idle"), 2000);
    return () => clearTimeout(reset);
  }, [state]);

  async function copy() {
    const current = { text };
    attempt.current = current;
    try {
      await navigator.clipboard.writeText(text);
      if (current === attempt.current) setState("copied");
    } catch {
      // The API can be absent, restricted by the host, or denied by the user.
      if (current === attempt.current) setState("failed");
    }
  }
  return { state, copy };
}
