-- Per-project Content MCP policy ceiling: `read`, `drafts` (default), or `publish`.
-- Decision: docs/decisions/2026-12-19-content-mcp-policy-and-write-tools.md.
ALTER TABLE public.projects
  ADD COLUMN content_mcp_policy text NOT NULL DEFAULT 'drafts'
  CONSTRAINT projects_content_mcp_policy_check
    CHECK (content_mcp_policy IN ('read', 'drafts', 'publish'));
