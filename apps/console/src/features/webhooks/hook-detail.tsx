import { type QueryClient, useMutation } from "@tanstack/react-query";
import { Pencil, Power, PowerOff, Trash } from "lucide-react";
import { useState } from "react";
import { ConfirmedAction } from "@/features/confirm/confirmed-action";
import { writeMessage } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { HookHook } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { Button } from "@/ui/button";
import { clip } from "@/ui/clip";
import { DetailSection, Fact, Facts } from "@/ui/detail";
import { FormStatus } from "@/ui/form-status";
import { Ident } from "@/ui/ident";
import { deleteHook, updateHook } from "./commands";
import { DeliveryLog } from "./delivery-log";
import { EditHookForm } from "./edit-form";
import { everyDataset, triggers, triggerTitles } from "./form";
import { LastDelivery } from "./hook-item";

// Filters are free text: show at most this much of one.
const shownFilter = 80;

type DetailProps = {
  api: Client;
  queryClient: QueryClient;
  hook: HookHook;
  datasets: readonly string[];
  canUpdate?: boolean;
  canDelete?: boolean;
};

/** One webhook, open: what it is or its edit form, turning it on or off, its log, deletion. */
export function HookDetail(props: DetailProps) {
  const { hook, canUpdate = true, canDelete = true } = props;
  const [editing, setEditing] = useState(false);
  const toggle = useMutation(updateHook(props.api, props.queryClient));
  const target = { project: hook.project, hook: hook.id };
  return (
    <>
      {canUpdate && (
        <div className="flex flex-wrap gap-1">
          <Button
            variant="secondary"
            size="sm"
            aria-expanded={editing}
            onClick={() => setEditing(!editing)}
          >
            <Pencil aria-hidden />
            Edit
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={toggle.isPending}
            onClick={() =>
              toggle.mutate({ input: { ...target, disabled: !hook.disabled }, dryRun: false })
            }
          >
            {hook.disabled ? <Power aria-hidden /> : <PowerOff aria-hidden />}
            {hook.disabled ? "Enable" : "Disable"}
          </Button>
        </div>
      )}
      <FormStatus failure={toggle.error && writeMessage(toggle.error)} />
      {editing && canUpdate ? (
        <EditHookForm {...props} onClose={() => setEditing(false)} />
      ) : (
        <HookFacts api={props.api} hook={hook} />
      )}
      <DeliveryLog api={props.api} hook={hook} />
      {canDelete && <DeleteHook {...props} />}
    </>
  );
}

/** Deleting a webhook, after its typed id. */
function DeleteHook(props: DetailProps) {
  const { hook } = props;
  return (
    <DetailSection
      title="Delete webhook"
      description="Deleting asks you to type its id first. Queued deliveries are canceled."
    >
      <ConfirmedAction
        mutation={deleteHook(props.api, props.queryClient)}
        target={{ project: hook.project, hook: hook.id }}
        label="Delete"
        icon={Trash}
        title="Delete webhook"
        consequence={(question) => (
          <>
            Webhook <code>{question.subject}</code> stops firing in project{" "}
            <code>{question.place}</code>, and its queued deliveries are canceled. Its secret and
            headers are deleted with it.
          </>
        )}
      />
    </DetailSection>
  );
}

/** What a webhook is: its state, target, dataset, triggers and filter, last delivery. */
function HookFacts(props: { api: Client; hook: HookHook }) {
  const { hook } = props;
  return (
    <Facts>
      <Fact term="State">
        {hook.disabled ? <Badge>Disabled</Badge> : <Badge tone="success">Enabled</Badge>}
      </Fact>
      <Fact term="Sends">
        <span className="font-mono text-xs wrap-anywhere">
          {hook.httpMethod} {hook.url}
        </span>
      </Fact>
      <Fact term="Webhook id">
        <Ident value={hook.id} label="webhook id" className="-ml-px" />
      </Fact>
      <Fact term="Dataset">
        <span className="font-mono text-xs">
          {hook.dataset === everyDataset ? "Every dataset" : hook.dataset}
        </span>
      </Fact>
      <Fact term="Fires on">
        <span className="flex flex-wrap gap-1">
          {triggers
            .filter((trigger) => hook.rule.on.includes(trigger))
            .map((trigger) => (
              <Badge key={trigger}>{triggerTitles[trigger]}</Badge>
            ))}
        </span>
      </Fact>
      <Fact term="Filter">
        <code className="text-xs wrap-anywhere text-muted-foreground">
          {hook.rule.filter ? clip(hook.rule.filter, shownFilter) : "Every document"}
        </code>
      </Fact>
      <Fact term="Last delivery">
        <LastDelivery {...props} />
      </Fact>
    </Facts>
  );
}
