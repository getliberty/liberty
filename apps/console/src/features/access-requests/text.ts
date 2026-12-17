import { clip } from "@/ui/clip";

// Requester-controlled text is shown as React text, never markup, and at most this long.
export const maxNote = 500;
export const maxUrl = 200;

export type RequestUrl =
  { kind: "link"; href: string; host: string; text: string } | { kind: "text"; text: string };

const loopback = /^(localhost|127(\.\d{1,3}){3}|\[::1\])$/;

/**
 * A requester-supplied page address. Only an https address (or http on loopback, for a local
 * Studio) without embedded credentials becomes a link; everything else stays inert text.
 */
export function requestUrl(raw: string): RequestUrl {
  const text = clip(raw, maxUrl);
  if (!URL.canParse(raw)) return { kind: "text", text };
  const url = new URL(raw);
  const secure = url.protocol === "https:";
  const local = url.protocol === "http:" && loopback.test(url.hostname);
  if (!(secure || local) || url.username || url.password) return { kind: "text", text };
  return { kind: "link", href: url.href, host: url.host, text: clip(url.href, maxUrl) };
}
