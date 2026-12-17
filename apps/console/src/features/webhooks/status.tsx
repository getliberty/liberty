import type { HookDeliveryAttempt } from "@/generated/types.gen";
import { Alert } from "@/ui/alert";
import { Badge, type BadgeTone } from "@/ui/badge";
import { RelativeTime } from "@/ui/relative-time";

/** Where a message's delivery is, as the server names it, in words and a tone. */
const statuses: Record<string, { label: string; tone: BadgeTone }> = {
  queued: { label: "Queued", tone: "neutral" },
  sending: { label: "Sending", tone: "brand" },
  transientFailure: { label: "Retrying", tone: "warning" },
  success: { label: "Delivered", tone: "success" },
  failure: { label: "Failed", tone: "destructive" },
  canceled: { label: "Canceled", tone: "neutral" },
};

/** A message's delivery status; one this console does not know yet shows as the server names it. */
export function DeliveryStatus(props: { status: string }) {
  const known = statuses[props.status];
  return <Badge tone={known?.tone ?? "neutral"}>{known?.label ?? props.status}</Badge>;
}

/** Why an attempt failed, as the server names it. */
export const failureReasons: Record<string, string> = {
  http: "HTTP error",
  network: "Network error",
  timeout: "Timed out",
  other: "Failed",
};

function nextStep({ failureReason, resultCode }: HookDeliveryAttempt) {
  if (failureReason === "timeout")
    return "Check endpoint latency. Acknowledge the request before starting slow work.";
  if (failureReason === "network")
    return "Check DNS, TLS and whether the endpoint is reachable from the server.";
  if (resultCode === 401 || resultCode === 403)
    return "Check authorization headers and signing secret configuration.";
  if (resultCode === 404 || resultCode === 405) return "Verify the receiving URL and HTTP method.";
  if (resultCode === 429) return "Check rate limits on the receiving service.";
  if (resultCode !== null && resultCode >= 500)
    return "Check the receiving service’s logs at the time of this attempt.";
  return "Open Attempts to inspect the response and compare it with the receiver’s logs.";
}

/** A newest-first prefix of failures, never extrapolated beyond the returned attempts. */
export function FailureSummary({
  attempts,
  now,
}: {
  attempts: readonly HookDeliveryAttempt[];
  now: number;
}) {
  const latest = attempts[0];
  if (!latest?.failureReason) return null;
  const firstSuccess = attempts.findIndex((attempt) => attempt.failureReason === null);
  const failed = firstSuccess < 0 ? attempts.length : firstSuccess;
  const reason = failureReasons[latest.failureReason] ?? latest.failureReason;
  return (
    <Alert
      tone="warning"
      role="status"
      title={failed === 1 ? "Latest attempt failed" : `Last ${failed} attempts failed`}
    >
      <span className="flex flex-wrap gap-x-2 text-[0.8125rem] text-muted-foreground">
        <span>
          {reason}
          {latest.resultCode !== null && ` ${latest.resultCode}`}
        </span>
        <span>{latest.duration} ms</span>
        <RelativeTime at={latest.createdAt} now={now} />
      </span>
      <p className="mt-1 text-[0.8125rem]">{nextStep(latest)}</p>
    </Alert>
  );
}
