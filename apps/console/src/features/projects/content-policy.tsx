import { type QueryClient, useMutation } from "@tanstack/react-query";
import { Shield } from "lucide-react";
import { useEffect, useState } from "react";
import { writeMessage } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { ProjectContentMcpPolicy } from "@/generated/types.gen";
import { vProjectContentMcpPolicy } from "@/generated/valibot.gen";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { cn } from "@/ui/cn";
import { FieldGroup } from "@/ui/field";
import { FormActions, FormStatus } from "@/ui/form-status";
import { setProjectContentPolicy } from "./commands";

const levels: readonly ProjectContentMcpPolicy[] = vProjectContentMcpPolicy.options.map(
  ({ literal }) => literal,
);

export const policyCopy: Record<
  ProjectContentMcpPolicy,
  { title: string; tone: BadgeTone; summary: string }
> = {
  read: {
    title: "Read only",
    tone: "neutral",
    summary: "Run GROQ queries and read documents. Agents cannot make changes.",
  },
  drafts: {
    title: "Drafts & releases",
    tone: "brand",
    summary:
      "Edit drafts and release versions, and discard their own drafts. Agents cannot publish or delete content.",
  },
  publish: {
    title: "Full publishing",
    tone: "warning",
    summary:
      "Publish, unpublish and delete documents and releases. Confirmation rules still apply.",
  },
};

/**
 * Per-project Content MCP ceiling (`read`, `drafts`, `publish`).
 * Lowering takes effect immediately on the next MCP call; raising never widens existing remote
 * OAuth grants until new consent is granted.
 */
export function ContentMcpPolicyCard(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  policy: ProjectContentMcpPolicy;
  canEdit: boolean;
}) {
  const { policy, canEdit } = props;
  const [selected, setSelected] = useState<ProjectContentMcpPolicy>(policy);
  const save = useMutation(setProjectContentPolicy(props.api, props.queryClient));

  useEffect(() => {
    setSelected(policy);
  }, [policy]);

  const active = policyCopy[policy];
  const changed = selected !== policy;

  return (
    <Card
      title="Content MCP policy"
      description="This policy limits what connected agents can do. Project and dataset permissions still apply."
    >
      <div className="@container grid gap-4">
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <Shield aria-hidden className="size-4 text-brand" />
          <span className="text-muted-foreground">Current policy</span>
          <Badge tone={active.tone}>{active.title}</Badge>
        </div>

        {canEdit ? (
          <form
            className="grid gap-4"
            aria-label="Content MCP policy"
            onSubmit={(event) => {
              event.preventDefault();
              if (!changed) return;
              save.mutate({ project: props.project, policy: selected });
            }}
          >
            <FieldGroup label="Policy level">
              <div className="grid gap-2 @3xl:grid-cols-3">
                {levels.map((level) => {
                  const copy = policyCopy[level];
                  const isSelected = selected === level;
                  return (
                    <label
                      key={level}
                      className={cn(
                        "grid cursor-pointer content-start gap-1.5 rounded-md border p-3 text-left transition-colors",
                        isSelected
                          ? "border-brand bg-brand-subtle"
                          : "border-border bg-background hover:border-input",
                      )}
                    >
                      <span className="flex items-center justify-between gap-2">
                        <span className="flex items-center gap-2 text-sm font-medium">
                          <input
                            type="radio"
                            name="content-mcp-policy"
                            value={level}
                            checked={isSelected}
                            disabled={save.isPending}
                            onChange={() => {
                              setSelected(level);
                              save.reset();
                            }}
                            className="accent-primary"
                          />
                          {copy.title}
                        </span>
                      </span>
                      <span className="text-xs leading-relaxed text-muted-foreground">
                        {copy.summary}
                      </span>
                    </label>
                  );
                })}
              </div>
            </FieldGroup>
            <FormStatus
              done={
                save.isSuccess &&
                `Content MCP policy updated to ${policyCopy[save.data.contentMcpPolicy].title} (${save.data.contentMcpPolicy}).`
              }
              failure={save.isError && writeMessage(save.error)}
            />
            <FormActions>
              <Button type="submit" disabled={!changed || save.isPending}>
                Save policy
              </Button>
              {changed && (
                <Button
                  variant="secondary"
                  disabled={save.isPending}
                  onClick={() => {
                    setSelected(policy);
                    save.reset();
                  }}
                >
                  Reset
                </Button>
              )}
            </FormActions>
          </form>
        ) : (
          <p className="max-w-prose text-sm leading-relaxed text-muted-foreground">
            {active.summary}
          </p>
        )}
      </div>
    </Card>
  );
}
