import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { renderToString } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { consoleRouter } from "@/app/router";
import { ChromeContext } from "@/app/shell/chrome";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { count } from "@/features/overview/counts";
import { bare } from "./markup";
import { harness, success } from "./query-harness";

const project = {
  id: "p1",
  displayName: "Blog",
  organizationId: "acme",
  contentMcpPolicy: "drafts",
};

const busy = {
  name: "production",
  headSeq: 4211,
  lastCommitAt: "2026-12-18T09:00:00Z",
  documents: { value: 10_000, capped: true },
  unsequenced: { value: 3, capped: false },
  oldestUnsequencedAt: "2026-12-18T09:01:00Z",
};
const quiet = {
  name: "staging",
  headSeq: null,
  lastCommitAt: null,
  oldestUnsequencedAt: null,
  documents: { value: 12, capped: false },
  unsequenced: { value: 0, capped: false },
};

/** An editor's overview: datasets and people, no tokens or webhooks. */
const editor = {
  datasets: [busy, quiet],
  members: { direct: 1, pendingInvitations: 2, pendingAccessRequests: 0 },
};

/** The project page at `/projects/p1` as the server renders it. */
async function page(overview: Record<string, unknown>) {
  const context = harness();
  context.request.mockImplementation(async (request) => {
    if (request.url.endsWith("project.get")) return success(project);
    if (request.url.endsWith("project.overview"))
      return success({ contentMcpPolicy: "drafts", ...overview });
    return success([]);
  });
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [`${import.meta.env.BASE_URL}projects/p1`] }),
  );
  await router.load();
  const theme = createThemeStore({
    storage: { getItem: () => null, setItem: vi.fn() },
    media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    root: { dataset: {}, style: { colorScheme: "" } },
  });
  const html = renderToString(
    <ChromeContext value={{ signOut: vi.fn() }}>
      <ThemeContext value={theme}>
        <QueryClientProvider client={context.queryClient}>
          <RouterProvider router={router} />
        </QueryClientProvider>
      </ThemeContext>
    </ChromeContext>,
  );
  const sent = context.request.mock.calls.map(([request]) => request.url.split("/").at(-1));
  context.dispose();
  // React separates adjacent text with empty comments; a person reads the text joined.
  return { html: bare(html).replaceAll("<!-- -->", ""), sent };
}

describe("counts", () => {
  it("marks a count the server stopped at its cap", () => {
    expect(count({ value: 10_000, capped: true })).toBe("10,000+");
    expect(count({ value: 9_999, capped: false })).toBe("9,999");
    expect(count(3)).toBe("3");
  });
});

describe("project overview", () => {
  it("is the project's home, read with one command", async () => {
    const { html, sent } = await page(editor);
    expect(html).not.toContain("Content MCP policy");
    expect(sent).toContain("project.overview");
    expect(sent).not.toContain("dataset.list");
  });

  it("shows capped counts, waiting commits and links to each section", async () => {
    const { html } = await page(editor);
    expect(html).toContain("10,000+");
    expect(html).toContain("Commits are waiting to be sequenced in production.");
    expect(html).toContain('href="/projects/p1/datasets"');
    expect(html).toContain('href="/projects/p1/members"');
    expect(html).toContain("Open invitations");
  });

  it("opens each available section from its heading and discloses the metrics source", async () => {
    const { html } = await page(editor);
    expect(html).toContain(
      '<h2><a href="/projects/p1/datasets"><span>Open </span>Datasets</a></h2>',
    );
    expect(html).toContain("<details><summary>About these figures</summary>");
  });

  it("links pending membership work directly from its count label", async () => {
    const { html } = await page({
      ...editor,
      members: { ...editor.members, pendingAccessRequests: 1 },
    });
    expect(html).toContain('href="/projects/p1/invitations">Open invitations</a>');
    expect(html).toContain('href="/projects/p1/access-requests">Request to review</a>');
  });

  it("scales document bars against the largest exact count shown", async () => {
    const larger = { ...busy, documents: { value: 48, capped: false } };
    const { html } = await page({ datasets: [quiet, larger] });
    expect(html).toContain('style="width:25%"');
    expect(html).toContain('style="width:100%"');
  });

  it("omits a comparison when counts are capped, all zero or only one is shown", async () => {
    const documents = { value: 0, capped: false };
    for (const datasets of [
      editor.datasets,
      [quiet],
      [
        { ...busy, documents },
        { ...quiet, documents },
      ],
    ]) {
      const { html } = await page({ datasets });
      const table = html.slice(html.indexOf("<table"), html.indexOf("</table>"));
      expect(table).toContain(quiet.name);
      expect(table).not.toContain('style="width:');
    }
  });

  it("reports an empty transaction history without claiming activity", async () => {
    const { html } = await page({ datasets: [quiet] });
    expect(html).toContain("No commits yet.");
  });

  it("distinguishes an empty dataset list from a withheld list", async () => {
    const { html } = await page({ datasets: [] });
    expect(html).toContain("No datasets yet.");
    expect(html).not.toContain("Most recently committed datasets");
  });

  it("says which parts your role does not list instead of showing zero", async () => {
    const { html } = await page(editor);
    const tokens = html.slice(html.indexOf('aria-label="API tokens"'));
    expect(tokens.slice(0, tokens.indexOf("</section>"))).toContain(
      "Your role in this project does not include this.",
    );
    const summaries = html.slice(html.indexOf('<section aria-label="Datasets"'));
    expect(summaries).toContain('aria-label="Webhooks"');
    expect(summaries).not.toContain('href="/projects/p1/tokens"');
    expect(summaries).not.toContain('href="/projects/p1/webhooks"');
  });

  it("reports webhook delivery over the server's window", async () => {
    const webhooks = {
      live: 2,
      disabled: 0,
      pending: { value: 0, capped: false },
      succeeded: { value: 40, capped: false },
      failed: { value: 1, capped: false },
      windowSeconds: 86_400,
      lastFailureAt: "2026-12-18T08:00:00Z",
    };
    const { html } = await page({ ...editor, tokens: 4, webhooks });
    expect(html).toContain("In the last 24 hours: 40 delivered,");
    expect(html).toContain("1 failed");
    expect(html).toContain('href="/projects/p1/webhooks"');
    expect(html).toContain("Review delivery logs");
  });
});
