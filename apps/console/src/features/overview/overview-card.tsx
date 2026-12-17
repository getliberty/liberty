import { Link } from "@tanstack/react-router";
import { ArrowRight, Lock } from "lucide-react";
import type { ReactNode } from "react";
import { type ProjectSection, projectSection } from "@/app/shell/sections";
import { cn } from "@/ui/cn";

/**
 * One part of a project's overview, named after the section it summarises and linking there. A
 * part the server left out (your role cannot list it) says so instead of showing zero.
 */
export function OverviewCard(props: {
  section: ProjectSection["routeId"];
  projectId: string;
  /** Whether the server answered this part. */
  shown: boolean;
  /** Why it is missing, when it is: who may see it. */
  withheld: string;
  children: ReactNode;
}) {
  const section = projectSection(props.section);
  const Icon = section.icon;
  const title = (
    <>
      <Icon aria-hidden className="size-4 text-muted-foreground" />
      {section.label}
    </>
  );
  return (
    <section aria-label={section.label} className="grid min-w-0 content-start gap-3">
      <h2 className="flex items-center gap-2 text-[0.9375rem] font-semibold tracking-tight">
        {props.shown ? (
          <Link
            to={section.to}
            params={{ projectId: props.projectId }}
            className="inline-flex min-h-6 items-center gap-2 rounded-sm hover:text-primary"
          >
            <span className="sr-only">Open </span>
            {title}
            <ArrowRight aria-hidden className="size-3.5 text-muted-foreground" />
          </Link>
        ) : (
          title
        )}
      </h2>
      {props.shown ? (
        props.children
      ) : (
        <p className="flex items-start gap-2 text-sm text-muted-foreground">
          <Lock aria-hidden className="mt-0.5 size-3.5 shrink-0" />
          {props.withheld}
        </p>
      )}
    </section>
  );
}

const tones = {
  plain: "text-foreground",
  quiet: "text-muted-foreground",
  warning: "text-warning",
} as const;

/** The first figure leads each summary. Read the label before the value. */
export function Figure(props: {
  value: string;
  label: ReactNode;
  tone?: keyof typeof tones;
  lead?: boolean;
}) {
  return (
    <div
      className={cn(
        "flex items-baseline gap-2 text-[0.8125rem]",
        props.lead ? "mb-1.5 flex-row-reverse justify-end" : "justify-between",
      )}
    >
      <dt className="text-muted-foreground">{props.label}</dt>
      <dd
        className={cn(
          "tabular-nums",
          props.lead ? "text-2xl font-semibold tracking-tight" : "font-medium",
          tones[props.tone ?? "plain"],
        )}
      >
        {props.value}
      </dd>
    </div>
  );
}

export function Figures(props: { children: ReactNode }) {
  return <dl className="grid gap-1.5">{props.children}</dl>;
}
