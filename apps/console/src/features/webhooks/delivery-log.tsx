import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronRight } from "lucide-react";
import { useState } from "react";
import { hasMoreRows, shownRows } from "@/features/paging";
import type { Client } from "@/generated/client";
import type { HookDeliveryAttempt, HookHook, HookMessage } from "@/generated/types.gen";
import { Alert } from "@/ui/alert";
import { Button } from "@/ui/button";
import { RelativeTime } from "@/ui/relative-time";
import { Skeleton } from "@/ui/skeleton";
import { logPage, messageAttempts, messagePage, refreshDeliveries } from "./queries";
import { DeliveryStatus, FailureSummary, failureReasons } from "./status";

const unreadable = "The delivery log could not load. Try again.";

/**
 * A webhook's delivery log: its messages, newest first, a page at a time, and on request each
 * message's attempts with their status code, duration and time. It shows only what the server
 * answers: never a payload, and a response body only as far as the server kept it.
 */
export function DeliveryLog(props: { api: Client; hook: HookHook }) {
  const { api, hook } = props;
  const client = useQueryClient();
  const [offset, setOffset] = useState(0);
  const page = useQuery({
    ...messagePage(api, hook.project, hook.id, offset),
    throwOnError: false,
  });
  const now = Date.now();
  return (
    <section aria-label={`Delivery log of ${hook.name}`} className="grid gap-3">
      <div className="flex items-center justify-between gap-2">
        <h4 className="text-[0.8125rem] font-semibold tracking-tight">Delivery log</h4>
        <Button
          size="sm"
          variant="secondary"
          disabled={page.isFetching}
          onClick={() => refreshDeliveries(client, api, hook.project, hook.id)}
        >
          {page.isFetching ? "Refreshing…" : "Refresh log"}
        </Button>
      </div>
      <RecentAttempts api={api} hook={hook} now={now} />
      {page.isPending && <Skeleton className="h-16 w-full" />}
      {page.isError && (
        <Alert tone="destructive" role="alert">
          {unreadable}{" "}
          <Button variant="secondary" size="sm" onClick={() => page.refetch()}>
            Try again
          </Button>
        </Alert>
      )}
      {page.data && page.data.result.length === 0 && (
        <p className="text-sm text-muted-foreground">
          {offset === 0 ? "Nothing has been delivered yet." : "No older messages."}
        </p>
      )}
      {page.data && page.data.result.length > 0 && (
        <ol className="grid gap-2">
          {shownRows(page.data.result, logPage).map((message) => (
            <MessageEntry key={message.id} api={api} hook={hook} message={message} now={now} />
          ))}
        </ol>
      )}
      <div className="flex gap-2">
        {offset > 0 && (
          <Button variant="secondary" size="sm" onClick={() => setOffset(offset - logPage)}>
            Newer
          </Button>
        )}
        {page.data && hasMoreRows(page.data.result, logPage) && (
          <Button variant="secondary" size="sm" onClick={() => setOffset(offset + logPage)}>
            Older
          </Button>
        )}
      </div>
    </section>
  );
}

/** One bounded read for the selected hook. Enqueue order cannot establish retry order. */
function RecentAttempts({ api, hook, now }: { api: Client; hook: HookHook; now: number }) {
  const recent = useQuery({ ...messageAttempts(api, hook.project, hook.id), throwOnError: false });
  if (recent.isError)
    return (
      <Alert tone="warning" role="status">
        Recent attempts are unavailable.{" "}
        <Button size="sm" variant="secondary" onClick={() => recent.refetch()}>
          Retry
        </Button>
      </Alert>
    );
  return recent.data ? <FailureSummary attempts={recent.data.result} now={now} /> : null;
}

/** One message: where its delivery is, and its attempts on request. */
function MessageEntry(props: { api: Client; hook: HookHook; message: HookMessage; now: number }) {
  const { message } = props;
  const [open, setOpen] = useState(false);
  return (
    <li className="grid gap-2 rounded-md border border-border bg-background px-3 py-2 text-sm">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <DeliveryStatus status={message.status} />
        {message.resultCode !== null && <code className="ident">{message.resultCode}</code>}
        <span className="text-muted-foreground">
          {message.failureCount === 1
            ? "1 failed attempt"
            : `${message.failureCount} failed attempts`}
        </span>
        <span className="font-mono text-[0.8125rem] text-muted-foreground">{message.dataset}</span>
        <RelativeTime at={message.createdAt} now={props.now} className="text-muted-foreground" />
        <Button
          variant="ghost"
          size="sm"
          className="ml-auto"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          <ChevronRight aria-hidden className={open ? "rotate-90" : undefined} />
          Attempts
        </Button>
      </div>
      {open && <AttemptList {...props} />}
    </li>
  );
}

export function AttemptList(props: {
  api: Client;
  hook: HookHook;
  message: HookMessage;
  now: number;
}) {
  const { hook } = props;
  const attempts = useQuery({
    ...messageAttempts(props.api, hook.project, hook.id, props.message.id),
    throwOnError: false,
  });
  if (attempts.isPending) return <Skeleton className="h-8 w-full" />;
  if (attempts.isError) {
    return (
      <Alert tone="destructive" role="alert">
        {unreadable}
      </Alert>
    );
  }
  if (attempts.data.result.length === 0) {
    return <p className="text-muted-foreground">No attempt has finished yet.</p>;
  }
  return (
    <ol aria-label="Attempts" className="grid gap-1.5 border-l border-border pl-3">
      {attempts.data.result.map((attempt) => (
        <AttemptEntry key={attempt.id} attempt={attempt} now={props.now} />
      ))}
    </ol>
  );
}

function AttemptEntry({ attempt, now }: { attempt: HookDeliveryAttempt; now: number }) {
  const reason = attempt.failureReason;
  return (
    <li className="grid gap-1">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className={reason ? "text-destructive" : "text-success"}>
          {reason ? (failureReasons[reason] ?? reason) : "Delivered"}
        </span>
        <code className="ident">{attempt.resultCode ?? "no response"}</code>
        <span className="text-muted-foreground">{attempt.duration} ms</span>
        <RelativeTime at={attempt.createdAt} now={now} className="text-muted-foreground" />
      </div>
      {attempt.resultBody && (
        <details className="text-[0.8125rem]">
          <summary className="cursor-pointer text-muted-foreground">Response start</summary>
          <pre className="mt-1 max-h-40 overflow-auto rounded-sm bg-muted p-2 font-mono whitespace-pre-wrap">
            {attempt.resultBody}
          </pre>
        </details>
      )}
    </li>
  );
}
