import { useMutation } from "@tanstack/react-query";
import { ChevronDown, Database, Play } from "lucide-react";
import { type KeyboardEvent, useCallback, useRef, useState } from "react";
import { shortcutLabel } from "@/app/palette/shortcut";
import type { Client } from "@/generated/client";
import { Alert } from "@/ui/alert";
import { Button } from "@/ui/button";
import { ChoiceGroup } from "@/ui/choice-group";
import { CopyButton } from "@/ui/copy-button";
import { Select } from "@/ui/select";
import { Editor } from "./code";
import { explainErrorMessage, formatLatency, parseParamsJson, runGroqExplain } from "./commands";
import { exampleQueries, type PerspectiveChoice, perspectives } from "./examples";
import { ExecutionReceipt, PushdownPlanPanel, ResultViewer } from "./explain-plan";

import { Panes } from "./panes";
import "./workspace.css";

type Scope = { api: Client; project: string; datasets: readonly string[] };

/** The server reports execution time only on success. Measure the failed request end to end. */
function useExecution(api: Client) {
  const started = useRef<number | undefined>(undefined);
  const [elapsed, setElapsed] = useState<string>();
  const run = useMutation({
    ...runGroqExplain(api),
    onError: () => {
      if (started.current !== undefined)
        setElapsed(formatLatency((performance.now() - started.current) * 1000));
    },
    onSettled: () => {
      started.current = undefined;
    },
  });
  function submit(input: Parameters<typeof run.mutate>[0]) {
    if (started.current !== undefined) return;
    setElapsed(undefined);
    started.current = performance.now();
    run.mutate(input);
  }
  return { run, submit, elapsed };
}

function useRunner({ api, project, datasets }: Scope) {
  const [selected, setDataset] = useState(datasets[0] ?? "");
  const dataset = datasets.includes(selected) ? selected : "";
  const [perspective, setPerspective] = useState<PerspectiveChoice>("published");
  const [query, setQuery] = useState<string>(exampleQueries[0].query);
  const [params, setParams] = useState("");
  const [showParams, setShowParams] = useState(false);
  const [error, setError] = useState<string>();
  const [last, setLast] = useState<{ query: string; params: string }>();
  const { run, submit: execute, elapsed } = useExecution(api);
  const scope = run.variables;
  const matches =
    scope?.project === project && scope.dataset === dataset && scope.perspective === perspective;
  const changed = last?.query !== query || last.params !== params;
  const restore = useCallback(() => {
    if (!last) return;
    setQuery(last.query);
    setParams(last.params);
    setError(undefined);
  }, [last]);

  function submit() {
    if (run.isPending || !dataset) return;
    if (!query.trim()) return setError("Enter a GROQ expression to evaluate.");
    const parsed = parseParamsJson(params);
    if (!parsed.ok) {
      setShowParams(true);
      return setError(parsed.error);
    }
    setError(undefined);
    setLast({ query, params });
    execute({ project, dataset, perspective, query: query.trim(), params: parsed.params });
  }
  function shortcut(event: KeyboardEvent<HTMLFormElement>) {
    if (
      (event.metaKey || event.ctrlKey) &&
      event.key === "Enter" &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      submit();
    }
  }
  return {
    dataset,
    setDataset,
    perspective,
    setPerspective,
    query,
    params,
    showParams,
    setShowParams,
    editQuery: (text: string) => {
      setQuery(text);
      setError(undefined);
    },
    editParams: (text: string) => {
      setParams(text);
      setError(undefined);
    },
    submit,
    shortcut,
    pending: run.isPending,
    restore: matches && changed && run.data ? restore : undefined,
    failureTitle: error
      ? "Query not sent"
      : elapsed
        ? `Query failed · ${elapsed} round trip`
        : "Query failed",
    failure: error ?? (matches && !changed && run.isError ? explainErrorMessage(run.error) : null),
    data: matches ? run.data : undefined,
  };
}

type Runner = ReturnType<typeof useRunner>;

function Toolbar({ runner: r, datasets }: { runner: Runner; datasets: Scope["datasets"] }) {
  return (
    <div className="groq-toolbar">
      <div className="flex items-center gap-2 min-w-0">
        <Database aria-hidden className="size-4 shrink-0 text-muted-foreground" />
        <Select
          aria-label="Dataset"
          value={r.dataset}
          onChange={(event) => r.setDataset(event.currentTarget.value)}
        >
          {!r.dataset && (
            <option value="" disabled>
              Choose a dataset
            </option>
          )}
          {datasets.map((name) => (
            <option key={name}>{name}</option>
          ))}
        </Select>
      </div>
      <ChoiceGroup
        label="Perspective"
        options={perspectives}
        value={r.perspective}
        onChange={r.setPerspective}
      />
      <Button
        type="submit"
        disabled={r.pending || !r.dataset}
        aria-keyshortcuts="Meta+Enter Control+Enter"
      >
        <Play aria-hidden />
        {r.pending ? "Running…" : "Run query"}
        <kbd aria-hidden>{shortcutLabel(navigator.platform, "↵")}</kbd>
      </Button>
    </div>
  );
}

function QueryPane({ runner: r }: { runner: Runner }) {
  return (
    <div className="query-pane">
      <div className="groq-bar">
        GROQ
        <label className="example-picker">
          Examples <ChevronDown aria-hidden />
          <select
            aria-label="Load example query"
            value=""
            onChange={(event) => r.editQuery(event.currentTarget.value)}
          >
            <option value="" disabled>
              Load example
            </option>
            {exampleQueries.map((item) => (
              <option key={item.label} value={item.query}>
                {item.label}
              </option>
            ))}
          </select>
        </label>
        <CopyButton label="Copy query" value={r.query} />
      </div>
      <Editor language="groq" value={r.query} onChange={r.editQuery} />
      <button
        className="groq-bar params-toggle"
        type="button"
        aria-expanded={r.showParams}
        onClick={() => r.setShowParams(!r.showParams)}
      >
        <ChevronDown aria-hidden />
        $params
        <span>{r.params.trim() ? "JSON · Set" : "JSON object"}</span>
      </button>
      {r.showParams && <Editor language="json" value={r.params} onChange={r.editParams} />}
    </div>
  );
}

export function GroqPlayground(props: Scope) {
  const r = useRunner(props);
  return (
    <form
      className="groq-workspace"
      aria-label="GROQ query playground"
      onKeyDown={r.shortcut}
      onSubmit={(event) => {
        event.preventDefault();
        r.submit();
      }}
    >
      <h2 className="text-base font-semibold tracking-tight">GROQ playground</h2>
      <div className="groq-board">
        <Toolbar runner={r} datasets={props.datasets} />
        <Panes query={<QueryPane runner={r} />}>
          {r.data && !r.failure ? (
            <ResultViewer value={r.data.result} restore={r.restore} />
          ) : (
            <section className="result-pane">
              <div className="groq-bar">Result</div>
              {r.failure ? (
                <div className="p-4">
                  <Alert tone="destructive" role="alert" title={r.failureTitle}>
                    {r.failure}
                  </Alert>
                </div>
              ) : (
                <div role="status" className="result-empty">
                  <strong>{r.pending ? "Running query…" : "Ready to run"}</strong>
                  <span>Run your query to see JSON results, timing and SQL pushdown.</span>
                </div>
              )}
            </section>
          )}
        </Panes>
        {r.data && !r.failure && <ExecutionReceipt data={r.data} />}
      </div>
      {r.data && !r.failure && <PushdownPlanPanel scans={r.data.scans} />}
    </form>
  );
}
