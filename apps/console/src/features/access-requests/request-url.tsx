import { requestUrl } from "./text";

/** The page a request came from: the host stays visible, and only a checked address links. */
export function RequestUrl({ raw }: { raw: string }) {
  const url = requestUrl(raw);
  if (url.kind === "text") {
    return (
      <span className="mt-1 block text-[0.8125rem] text-muted-foreground">
        From an unverified address: <span className="wrap-anywhere">{url.text}</span>
      </span>
    );
  }
  return (
    <span className="mt-1 block text-[0.8125rem] text-muted-foreground">
      From <strong className="font-medium text-foreground">{url.host}</strong>:{" "}
      <a
        className="text-link wrap-anywhere"
        href={url.href}
        target="_blank"
        rel="noopener noreferrer"
        referrerPolicy="no-referrer"
      >
        {url.text}
      </a>
    </span>
  );
}
