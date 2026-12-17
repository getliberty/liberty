import { useQuery } from "@tanstack/react-query";
import type { Client } from "@/generated/client";
import type { HookHook } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { RelativeTime } from "@/ui/relative-time";
import { lastMessage } from "./queries";
import { DeliveryStatus } from "./status";

/** A webhook in a list: its name, whether it is off, its newest delivery, and where it sends. */
export function HookItem(props: { api: Client; hook: HookHook }) {
  const { hook } = props;
  return (
    <>
      <span className="flex min-w-0 items-center gap-2">
        <span className="truncate font-medium">{hook.name}</span>
        {hook.disabled && <Badge>Disabled</Badge>}
        <span className="ml-auto">
          <LastStatus {...props} />
        </span>
      </span>
      <span className="truncate font-mono text-xs text-muted-foreground">
        {hook.httpMethod} {hook.url}
      </span>
    </>
  );
}

/** The newest message's status alone, for the list; nothing while it loads or cannot be read. */
function LastStatus(props: { api: Client; hook: HookHook }) {
  const { hook } = props;
  const last = useQuery({ ...lastMessage(props.api, hook.project, hook.id), throwOnError: false });
  const message = last.data?.result[0];
  return message ? <DeliveryStatus status={message.status} /> : null;
}

/** The newest message's status and age; a failed read says so here and nowhere else. */
export function LastDelivery(props: { api: Client; hook: HookHook }) {
  const { hook } = props;
  const last = useQuery({ ...lastMessage(props.api, hook.project, hook.id), throwOnError: false });
  if (last.isPending) return <span className="text-muted-foreground">…</span>;
  if (last.isError) return <span className="text-muted-foreground">Unavailable</span>;
  const [message] = last.data.result;
  if (!message) return <span className="text-muted-foreground">None yet</span>;
  return (
    <span className="flex flex-wrap items-center gap-2">
      <DeliveryStatus status={message.status} />
      <RelativeTime at={message.createdAt} now={Date.now()} className="text-muted-foreground" />
    </span>
  );
}
