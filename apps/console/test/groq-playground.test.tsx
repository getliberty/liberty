// @vitest-environment happy-dom
import { QueryClientProvider } from "@tanstack/react-query";
import { act, useState } from "react";
import { describe, expect, it } from "vitest";
import { formatLatency, parseParamsJson } from "@/features/groq/commands";
import { receiptCoverage } from "@/features/groq/examples";
import { ResultViewer } from "@/features/groq/explain-plan";
import { Panes } from "@/features/groq/panes";
import { GroqPlayground } from "@/features/groq/playground";
import type { Client } from "@/generated/client";
import { click, mount, openConsole, press, settle, typeInto } from "./console-dom";
import { harness, refused, success } from "./query-harness";

function ProjectSwitcher(props: {
  api: Client;
  register?: (set: (next: string) => void) => void;
  refresh?: (set: (next: string[]) => void) => void;
}) {
  const [project, setProject] = useState("proja");
  const [datasets, setDatasets] = useState(["production"]);
  props.register?.(setProject);
  props.refresh?.(setDatasets);
  return <GroqPlayground api={props.api} project={project} datasets={datasets} />;
}

function textareaFor(label: string): HTMLTextAreaElement {
  const matched = [...document.querySelectorAll("label")].find((el) => el.textContent === label);
  const control = matched && document.getElementById(matched.htmlFor);
  if (!(control instanceof HTMLTextAreaElement)) {
    throw new Error(`No textarea labelled ${label}`);
  }
  return control;
}

describe("GROQ playground helpers", () => {
  it("reports mixed coverage and surfaces a fallback on any scan", () => {
    const scans = [{ coverage: "filtered" }, { coverage: "ordered" }] as const;
    expect(receiptCoverage(scans)).toBe("Mixed coverage");
    expect(receiptCoverage([...scans, { coverage: "none", fallback: "sql_error" }])).toBe(
      "Fallback",
    );
  });
  it("formats sub-millisecond and millisecond latencies crisply", () => {
    expect(formatLatency(420)).toBe("0.42 ms");
    expect(formatLatency(1_250)).toBe("1.25 ms");
    expect(formatLatency(14_500)).toBe("14.5 ms");
    expect(formatLatency(142_300)).toBe("142 ms");
  });

  it("validates optional JSON parameter objects", () => {
    expect(parseParamsJson("")).toEqual({ ok: true, params: {} });
    expect(parseParamsJson('{"type": "post", "limit": 5}')).toEqual({
      ok: true,
      params: { type: "post", limit: 5 },
    });
    expect(parseParamsJson("{bad json").ok).toBe(false);
    expect(parseParamsJson("[1, 2, 3]").ok).toBe(false);
    expect(parseParamsJson("null").ok).toBe(false);
  });
});

it("resizes the query pane by keyboard within bounds and resets to equal widths", async () => {
  await mount(<Panes query="Query">Result</Panes>);
  const handle = document.querySelector<HTMLElement>('[aria-label="Query pane width"]');
  handle?.focus();
  const width = () => Number(handle?.getAttribute("aria-valuenow"));
  expect(width()).toBe(50);
  await press("ArrowRight");
  expect(width()).toBeGreaterThan(50);
  await press("Home");
  await press("ArrowLeft");
  expect(width()).toBe(Number(handle?.getAttribute("aria-valuemin")));
  await press("End");
  expect(width()).toBe(Number(handle?.getAttribute("aria-valuemax")));
  await press("Enter");
  expect(width()).toBe(50);
});

describe("GroqPlayground", () => {
  it("submits a query and renders latency, SQL pushdown badge, cache status, SQL plan, and JSON result", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      success({
        result: [{ _id: "post-1", _type: "post", title: "Hello Liberty" }],
        elapsedUs: 420,
        compileCacheHit: true,
        perspective: "published",
        scans: [
          {
            coverage: "exact",
            sql: "SELECT d.id, d.body::text FROM public.documents d WHERE d.dataset_id = $1 AND (d.type = $2::text) ORDER BY d.id ASC LIMIT $3::int8 OFFSET $4::int8",
          },
        ],
      }),
    );

    await mount(
      <QueryClientProvider client={queryClient}>
        <GroqPlayground api={api} project="p1" datasets={["production", "staging"]} />
      </QueryClientProvider>,
    );

    const textarea = textareaFor("GROQ query");
    const initial = '*[_type == "post"] | order(_createdAt desc)[0...5]';
    await typeInto(textarea, initial);

    await click(document.querySelector('button[type="submit"]'));

    await settle(() => {
      expect(document.body.textContent).toContain("0.42 ms");
    });

    expect(document.body.textContent).toContain("Exact SQL pushdown");
    expect(document.body.textContent).toContain("Compile cache: hit");
    expect(document.body.textContent).toContain("1 scan");
    expect(document.body.textContent).toContain("1 item");
    expect(document.body.textContent).toContain("WHERE d.dataset_id = $1");
    expect(document.body.textContent).toContain("Hello Liberty");
    expect(document.querySelector('.groq-scan [data-token="param"]')?.textContent).toBe("$1");
    expect(document.querySelectorAll('.scan-stages [data-pushed="true"]')).toHaveLength(3);
    expect(document.querySelector('.result-pane [data-token="key"]')?.textContent).toBe('"_id"');
    const changed = "*[_type == $type] // <img src=x>";
    await typeInto(textarea, changed);
    const layer = document.querySelector(".source-layer pre");
    expect(layer?.textContent).toBe(changed);
    expect(layer?.querySelector('[data-token="param"]')?.textContent).toBe("$type");
    expect(layer?.querySelector("img")).toBeNull();
    expect(document.body.textContent).toContain("Last run");
    await click(document.querySelector(".params-toggle"));
    const params = textareaFor("Parameters (JSON object)");
    await typeInto(params, '{"type":"post"}');
    await click(
      [...document.querySelectorAll("button")].find((el) => el.textContent === "Restore last run"),
    );
    expect(textarea.value).toBe(initial);
    expect(params.value).toBe("");
    expect(document.body.textContent).not.toContain("Last run");
    expect(request).toHaveBeenCalledTimes(1);
    await click(document.querySelector('fieldset[aria-label="Perspective"] button:last-child'));
    expect(document.body.textContent).not.toContain("Hello Liberty");
    expect(document.querySelector(".groq-plan")).toBeNull();

    const sent = request.mock.calls[0]?.[0];
    expect(sent?.url).toContain("/console/api/v1/commands/groq.explain");
    const body = await sent?.clone().json();
    expect(body).toEqual({
      project: "p1",
      dataset: "production",
      query: '*[_type == "post"] | order(_createdAt desc)[0...5]',
      perspective: "published",
      params: {},
    });
  });

  it("displays GROQ syntax errors returned by the server", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      refused(
        {
          code: "invalid",
          field: "query",
          message: "GROQ syntax error: unexpected end of input",
        },
        400,
      ),
    );

    await mount(
      <QueryClientProvider client={queryClient}>
        <GroqPlayground api={api} project="p1" datasets={["production"]} />
      </QueryClientProvider>,
    );

    const textarea = textareaFor("GROQ query");
    await typeInto(textarea, "*[_type ==");
    await click(document.querySelector('button[type="submit"]'));

    await settle(() => {
      const alert = document.querySelector('[role="alert"]');
      expect(alert?.textContent).toMatch(/Query failed · [\d.]+ ms round trip/);
      expect(alert?.textContent).toContain("GROQ syntax error: unexpected end of input");
    });
  });

  it("rejects invalid JSON params before sending a request", async () => {
    const { queryClient, api, request } = harness();

    await mount(
      <QueryClientProvider client={queryClient}>
        <GroqPlayground api={api} project="p1" datasets={["production"]} />
      </QueryClientProvider>,
    );

    const toggleParams = [...document.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("$params"),
    );
    await click(toggleParams ?? null);

    const paramsArea = textareaFor("Parameters (JSON object)");
    await typeInto(paramsArea, "[1, 2, 3]");

    await click(document.querySelector('button[type="submit"]'));

    await settle(() => {
      const alert = document.querySelector('[role="alert"]');
      expect(alert?.textContent).toContain("Query not sent");
      expect(alert?.textContent).not.toContain("round trip");
      expect(alert?.textContent).toContain("Parameters must be a JSON object");
    });
    expect(request).not.toHaveBeenCalled();
  });

  it("submits with Cmd/Ctrl+Enter shortcut and shows fallback warnings when present", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      success({
        result: [],
        elapsedUs: 1_500,
        compileCacheHit: false,
        perspective: "raw",
        scans: [{ coverage: "none", fallback: "self_check" }],
      }),
    );

    await mount(
      <QueryClientProvider client={queryClient}>
        <GroqPlayground api={api} project="p1" datasets={["production"]} />
      </QueryClientProvider>,
    );

    const rawButton = [
      ...document.querySelectorAll('fieldset[aria-label="Perspective"] button'),
    ].find((button) => button.textContent === "Raw");
    await click(rawButton ?? null);

    const textarea = textareaFor("GROQ query");
    await act(async () => {
      textarea.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }),
      );
    });

    await settle(() => {
      expect(document.body.textContent).toContain("1.50 ms");
    });
    expect(document.body.textContent).toContain("Rust eval");
    expect(document.body.textContent).toContain("Compile cache: miss");
    expect(document.body.textContent).toContain("Fallback: self_check");
    expect(document.body.textContent).toContain("project administrators only");
  });

  it("ignores duplicate Cmd/Ctrl+Enter submissions while a query is in flight", async () => {
    const { queryClient, api, request } = harness();
    let resolveRun!: (response: Response) => void;
    request.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          resolveRun = resolve;
        }),
    );

    await mount(
      <QueryClientProvider client={queryClient}>
        <GroqPlayground api={api} project="p1" datasets={["production"]} />
      </QueryClientProvider>,
    );

    const textarea = textareaFor("GROQ query");
    await act(async () => {
      textarea.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }),
      );
    });
    await settle(() => {
      expect(request).toHaveBeenCalledTimes(1);
    });

    await act(async () => {
      textarea.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }),
      );
    });
    expect(request).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveRun(
        success({
          result: [],
          elapsedUs: 100,
          compileCacheHit: true,
          perspective: "published",
          scans: [],
        }),
      );
    });
    await settle(() => {
      expect(document.body.textContent).toContain("0.10 ms");
    });
  });

  it("clears results and ignores stale in-flight responses when switching projects", async () => {
    let resolveInFlight!: (response: Response) => void;
    let explainCalls = 0;

    const { router } = await openConsole("projects/proja/groq", async (req) => {
      const command = req.url.split("/").at(-1) ?? "";
      switch (command) {
        case "project.get": {
          const body = (await req.clone().json()) as { project: string };
          return success({
            id: body.project,
            displayName: body.project === "proja" ? "Project A" : "Project B",
            organizationId: "acme",
            contentMcpPolicy: "drafts",
            createdAt: "2026-12-01T00:00:00Z",
          });
        }
        case "dataset.list":
          return success([{ name: "production", aclMode: "public" }]);
        case "groq.explain": {
          explainCalls += 1;
          return new Promise<Response>((resolve) => {
            resolveInFlight = resolve;
          });
        }
        default:
          return success([]);
      }
    });

    await settle(() => {
      expect(document.body.textContent).toContain("GROQ playground");
    });

    await click(document.querySelector('button[type="submit"]'));
    await settle(() => {
      expect(explainCalls).toBe(1);
    });

    await act(async () => {
      await router.navigate({
        to: "/projects/$projectId/groq",
        params: { projectId: "projb" },
      });
    });

    resolveInFlight(
      success({
        result: [{ _id: "secret-a", title: "Secret from Project A" }],
        elapsedUs: 320,
        compileCacheHit: false,
        perspective: "published",
        scans: [],
      }),
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    expect(document.body.textContent).not.toContain("Secret from Project A");
  });

  it("never shows Project A results under Project B when project prop changes", async () => {
    const { queryClient, api, request } = harness();
    let resolveInFlight!: (response: Response) => void;
    request.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          resolveInFlight = resolve;
        }),
    );

    let setProject!: (next: string) => void;

    await mount(
      <QueryClientProvider client={queryClient}>
        <ProjectSwitcher
          api={api}
          register={(update) => {
            setProject = update;
          }}
        />
      </QueryClientProvider>,
    );

    await click(document.querySelector('button[type="submit"]'));
    await settle(() => {
      expect(request).toHaveBeenCalledTimes(1);
    });

    await act(async () => {
      setProject("projb");
    });

    await act(async () => {
      resolveInFlight(
        success({
          result: [{ _id: "secret-a", title: "Secret from Project A" }],
          elapsedUs: 320,
          compileCacheHit: false,
          perspective: "published",
          scans: [],
        }),
      );
      await new Promise((resolve) => setTimeout(resolve, 25));
    });

    expect(document.body.textContent).not.toContain("Secret from Project A");
  });
});

describe("ResultViewer", () => {
  it("caps large result previews and expands on demand while preserving full copy", async () => {
    const tailMarker = "END_MARKER_VISIBLE_ONLY_WHEN_EXPANDED";
    const large = {
      padding: "x".repeat(70_000),
      tail: tailMarker,
    };

    await mount(<ResultViewer value={large} />);

    const pre = document.querySelector("pre");
    expect(pre?.textContent).not.toContain(tailMarker);
    const expandButton = [...document.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("Show full result"),
    );
    expect(expandButton).toBeDefined();

    await click(expandButton);

    await settle(() => {
      expect(document.querySelector("pre")?.textContent).toContain(tailMarker);
    });
    const remainingButton = [...document.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("Show full result"),
    );
    expect(remainingButton).toBeUndefined();
  });
});

it("keeps the query target on refresh and requires a choice if it disappears", async () => {
  const { queryClient, api, request } = harness();
  let refresh!: (names: string[]) => void;
  await mount(
    <QueryClientProvider client={queryClient}>
      <ProjectSwitcher
        api={api}
        refresh={(set) => {
          refresh = set;
        }}
      />
    </QueryClientProvider>,
  );
  const picker = document.querySelector<HTMLSelectElement>('select[aria-label="Dataset"]');
  await act(async () => refresh(["archive", "production"]));
  expect(picker?.value).toBe("production");
  await act(async () => refresh(["archive"]));
  expect(picker?.value).toBe("");
  expect(document.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
  expect(request).not.toHaveBeenCalled();
});
