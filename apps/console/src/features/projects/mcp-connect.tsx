import { Terminal } from "lucide-react";
import { useState } from "react";
import type { ProjectContentMcpPolicy } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { ChoiceGroup } from "@/ui/choice-group";
import { copyIcons } from "@/ui/copy-button";
import { useCopy } from "@/ui/use-copy";
import { policyCopy } from "./content-policy";

export type McpClientKind = "claude-code" | "cursor" | "windsurf";
export type McpTransportKind = "remote" | "stdio";

/** Explicit placeholder origin for the dedicated Remote Content MCP listener. */
export const DEFAULT_CONTENT_MCP_ORIGIN = "https://content.mcp.example.com";

const clients: readonly { id: McpClientKind; label: string; configPath: string }[] = [
  { id: "claude-code", label: "Claude Code", configPath: "CLI command or .mcp.json" },
  { id: "cursor", label: "Cursor", configPath: ".cursor/mcp.json" },
  { id: "windsurf", label: "Windsurf", configPath: "~/.codeium/windsurf/mcp_config.json" },
];

const transports: readonly { id: McpTransportKind; label: string }[] = [
  { id: "remote", label: "Remote OAuth" },
  { id: "stdio", label: "Local stdio" },
];

/** Wraps a CLI argument in POSIX single quotes, escaping embedded single quotes. */
export function shellQuote(arg: string): string {
  return `'${arg.replaceAll("'", "'\\''")}'`;
}

function resolveMcpOrigin(raw?: string): { origin: string; usesPlaceholderOrigin: boolean } {
  if (raw && URL.canParse(raw)) {
    const parsed = new URL(raw);
    if ((parsed.protocol === "https:" || parsed.protocol === "http:") && parsed.origin !== "null") {
      return { origin: parsed.origin, usesPlaceholderOrigin: false };
    }
  }
  return { origin: DEFAULT_CONTENT_MCP_ORIGIN, usesPlaceholderOrigin: true };
}

function serverName(project: string): string {
  return `liberty-${project}`;
}

/** Builds the ready-to-copy MCP configuration snippet for a client and transport. */
export function buildMcpSnippet(options: {
  client: McpClientKind;
  transport: McpTransportKind;
  project: string;
  origin?: string;
}): { code: string; hint: string; usesPlaceholderOrigin: boolean } {
  const { client, transport, project } = options;
  const name = serverName(project);
  const { origin, usesPlaceholderOrigin } = resolveMcpOrigin(options.origin);
  const endpoint = `${origin}/mcp`;

  if (transport === "remote") {
    if (client === "claude-code") {
      return {
        code: `claude mcp add --transport http ${shellQuote(name)} ${shellQuote(endpoint)}`,
        hint: "Run in your terminal; Claude Code opens your OAuth provider to consent for this project.",
        usesPlaceholderOrigin,
      };
    }
    if (client === "windsurf") {
      return {
        code: JSON.stringify({ mcpServers: { [name]: { serverUrl: endpoint } } }, null, 2),
        hint: "Add to ~/.codeium/windsurf/mcp_config.json; sign in via OAuth when Windsurf connects.",
        usesPlaceholderOrigin,
      };
    }
    return {
      code: JSON.stringify({ mcpServers: { [name]: { url: endpoint } } }, null, 2),
      hint: "Add to .cursor/mcp.json; Cursor discovers the OAuth issuer from /.well-known/oauth-protected-resource/mcp.",
      usesPlaceholderOrigin,
    };
  }

  const stdioArgs = ["mcp", "--stdio", "--content-project", project];
  if (client === "claude-code") {
    return {
      code: [
        `claude mcp add --transport stdio ${shellQuote(name)} \\`,
        `  -e LIBERTY_DATABASE_URL="postgres://..." \\`,
        `  -e LIBERTY_TOKEN="<project-token>" \\`,
        `  -- liberty mcp --stdio --content-project ${shellQuote(project)}`,
      ].join("\n"),
      hint: "Trusted local host only. Use --project instead of --content-project for schema discovery without content tools.",
      usesPlaceholderOrigin: false,
    };
  }

  return {
    code: JSON.stringify(
      {
        mcpServers: {
          [name]: {
            command: "liberty",
            args: stdioArgs,
            env: {
              LIBERTY_DATABASE_URL: "postgres://...",
              LIBERTY_TOKEN: "<project-token>",
            },
          },
        },
      },
      null,
      2,
    ),
    hint: `Add to ${clients.find((item) => item.id === client)?.configPath ?? "your MCP config"} on a trusted local host.`,
    usesPlaceholderOrigin: false,
  };
}

/**
 * 1-click connection snippet generator for Claude Code, Cursor, and Windsurf over
 * Remote OAuth or Local stdio, reflecting the project's live Content MCP policy ceiling.
 */
export function McpConnectCard(props: {
  project: string;
  policy: ProjectContentMcpPolicy;
  mcpOrigin?: string;
}) {
  const [client, setClient] = useState<McpClientKind>("claude-code");
  const [transport, setTransport] = useState<McpTransportKind>("remote");
  const activePolicy = policyCopy[props.policy];
  const { code, hint, usesPlaceholderOrigin } = buildMcpSnippet({
    client,
    transport,
    project: props.project,
    origin: props.mcpOrigin,
  });
  const { state, copy } = useCopy(code);
  const CopyIcon = copyIcons[state];
  const copyLabel = {
    idle: "Copy snippet",
    copied: "Copied",
    failed: "Copy failed",
  }[state];

  return (
    <Card
      title="Connect an AI client"
      description="Copy a ready-to-run MCP setup for this project. All tool calls stay bounded by your project permissions and policy ceiling."
    >
      <div className="grid gap-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <ChoiceGroup label="AI client" options={clients} value={client} onChange={setClient} />
            <ChoiceGroup
              label="MCP transport"
              options={transports}
              value={transport}
              onChange={setTransport}
            />
          </div>

          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-muted-foreground">Policy ceiling</span>
            <Badge tone={activePolicy.tone}>{activePolicy.title}</Badge>
          </div>
        </div>

        <div className="overflow-hidden rounded-md border border-border bg-muted/30">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/50 px-3 py-1.5 text-xs text-muted-foreground">
            <span className="flex min-w-0 items-center gap-1.5 font-mono wrap-anywhere">
              <Terminal aria-hidden className="size-3.5" />
              {clients.find((item) => item.id === client)?.configPath}
            </span>
            <Button variant="secondary" size="sm" onClick={copy}>
              <CopyIcon aria-hidden className={state === "copied" ? "text-success" : undefined} />
              {copyLabel}
            </Button>
          </div>
          <pre className="overflow-x-auto p-3 font-mono text-xs leading-relaxed text-foreground">
            <code>{code}</code>
          </pre>
        </div>

        <p className="text-xs leading-relaxed wrap-anywhere text-muted-foreground">
          {hint}{" "}
          {transport === "remote" && usesPlaceholderOrigin && (
            <>
              Replace{" "}
              <code className="font-mono text-foreground">{DEFAULT_CONTENT_MCP_ORIGIN}</code> with
              your dedicated Remote Content MCP host.{" "}
            </>
          )}
          {transport === "remote" && (
            <>
              Remote OAuth tokens are capped at{" "}
              <strong className="font-medium text-foreground">
                {activePolicy.title} ({props.policy})
              </strong>
              ; lowering the policy takes effect on the next call.
            </>
          )}
        </p>
      </div>
    </Card>
  );
}
