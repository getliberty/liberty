import { Link } from "@tanstack/react-router";
import { RelativeTime } from "@/ui/relative-time";
import { count, counted } from "./counts";
import { Figure, Figures, OverviewCard } from "./overview-card";
import type { Overview } from "./queries";

/** "24 hours", "45 minutes": how far back the attempts were counted. */
export function windowText(seconds: number) {
  const hours = seconds / 3600;
  if (Number.isInteger(hours)) return `${hours} ${counted(hours, "hour", "hours")}`;
  const minutes = Math.round(seconds / 60);
  return `${minutes} ${counted(minutes, "minute", "minutes")}`;
}

/** Whether the project's webhooks deliver: hooks, the backlog, and recent attempts. */
export function WebhookHealth(props: {
  projectId: string;
  webhooks: Overview["webhooks"];
  withheld: string;
  now: number;
}) {
  const hooks = props.webhooks;
  return (
    <OverviewCard
      section="/projects/$projectId/webhooks"
      projectId={props.projectId}
      shown={hooks != null}
      withheld={props.withheld}
    >
      {hooks && (
        <div className="grid gap-3">
          <Figures>
            <Figure lead value={count(hooks.live)} label="Delivering" />
            <Figure
              value={count(hooks.disabled)}
              label="Disabled"
              tone={hooks.disabled ? "plain" : "quiet"}
            />
            <Figure
              value={count(hooks.pending)}
              label="Waiting to deliver"
              tone={hooks.pending.value ? "warning" : "quiet"}
            />
          </Figures>
          <p className="text-xs leading-relaxed text-muted-foreground">
            In the last {windowText(hooks.windowSeconds)}: {count(hooks.succeeded)} delivered,{" "}
            <span className={hooks.failed.value ? "text-destructive" : undefined}>
              {count(hooks.failed)} failed
            </span>
            {hooks.lastFailureAt && (
              <>
                {", the latest "}
                <RelativeTime at={hooks.lastFailureAt} now={props.now} />
              </>
            )}
            .
          </p>
          {hooks.failed.value > 0 && (
            <Link
              to="/projects/$projectId/webhooks"
              params={{ projectId: props.projectId }}
              className="text-link w-fit text-[0.8125rem]"
            >
              Review delivery logs
            </Link>
          )}
        </div>
      )}
    </OverviewCard>
  );
}
