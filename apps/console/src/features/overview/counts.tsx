import { Link } from "@tanstack/react-router";
import { Figure, Figures, OverviewCard } from "./overview-card";
import type { Bounded, Overview } from "./queries";

const whole = new Intl.NumberFormat("en-US");

/** A count as the server read it: one it stopped at its cap reads "10,000+". */
export function count(value: number | Bounded) {
  if (typeof value === "number") return whole.format(value);
  return `${whole.format(value.value)}${value.capped ? "+" : ""}`;
}

/** The word for `value` of a thing: `one` for exactly one, else `many`. */
export function counted(value: number, one: string, many: string) {
  return value === 1 ? one : many;
}

/** The server includes the members section only when both of these lists are readable. */
function Pending(props: {
  projectId: string;
  to: "/projects/$projectId/invitations" | "/projects/$projectId/access-requests";
  value: number;
  label: string;
  tone: "plain" | "warning";
}) {
  const { value, label } = props;
  return (
    <Figure
      value={count(value)}
      tone={value ? props.tone : "quiet"}
      label={
        value ? (
          <Link className="text-link" to={props.to} params={{ projectId: props.projectId }}>
            {label}
          </Link>
        ) : (
          label
        )
      }
    />
  );
}

/** The project's people: members, and who waits to join. */
export function People(props: {
  projectId: string;
  members: Overview["members"];
  withheld: string;
}) {
  const people = props.members;
  return (
    <OverviewCard
      section="/projects/$projectId/members"
      projectId={props.projectId}
      shown={people != null}
      withheld={props.withheld}
    >
      {people && (
        <Figures>
          <Figure
            lead
            value={count(people.direct)}
            label={counted(people.direct, "Member", "Members")}
          />
          <Pending
            projectId={props.projectId}
            to="/projects/$projectId/invitations"
            value={people.pendingInvitations}
            label={counted(people.pendingInvitations, "Open invitation", "Open invitations")}
            tone="plain"
          />
          <Pending
            projectId={props.projectId}
            to="/projects/$projectId/access-requests"
            value={people.pendingAccessRequests}
            label={counted(people.pendingAccessRequests, "Request to review", "Requests to review")}
            tone="warning"
          />
        </Figures>
      )}
    </OverviewCard>
  );
}

/** The project's API tokens. */
export function Tokens(props: { projectId: string; tokens: Overview["tokens"]; withheld: string }) {
  const tokens = props.tokens;
  return (
    <OverviewCard
      section="/projects/$projectId/tokens"
      projectId={props.projectId}
      shown={tokens != null}
      withheld={props.withheld}
    >
      {tokens != null && (
        <Figures>
          <Figure lead value={count(tokens)} label={counted(tokens, "Token", "Tokens")} />
        </Figures>
      )}
    </OverviewCard>
  );
}
