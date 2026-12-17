import { ChevronDown, Database, Timer, Undo2 } from "lucide-react";
import { memo, useMemo, useState } from "react";
import type { GroqExplainResult, GroqExplainScan } from "@/generated/types.gen";
import { Alert } from "@/ui/alert";
import { Badge } from "@/ui/badge";
import { Button } from "@/ui/button";
import { CopyButton } from "@/ui/copy-button";
import { Highlight, previewLimit } from "./code";
import { formatLatency, resultSummary } from "./commands";
import { coverageMeta, fallbackCopy, operations, receiptCoverage } from "./examples";

export const ExecutionReceipt = memo(function ExecutionReceipt({
  data,
}: {
  data: GroqExplainResult;
}) {
  return (
    <section aria-label="Execution receipt" role="status" className="groq-receipt">
      <strong>
        <Timer aria-hidden />
        {formatLatency(data.elapsedUs)}
      </strong>
      <span title="Compiled GROQ query cache">
        Compile cache: {data.compileCacheHit ? "hit" : "miss"}
      </span>
      <span>
        {data.scans.length} {data.scans.length === 1 ? "scan" : "scans"}
      </span>
      <span>{receiptCoverage(data.scans)}</span>
      <span>{data.perspective}</span>
    </section>
  );
});

export const PushdownPlanPanel = memo(function PushdownPlanPanel({
  scans,
}: {
  scans: readonly GroqExplainScan[];
}) {
  return (
    <details className="groq-plan" open>
      <summary className="groq-bar">
        <Database aria-hidden />
        SQL pushdown
        <span>{scans.length ? "PostgreSQL" : "No scans reported"}</span>
        <ChevronDown aria-hidden />
      </summary>
      {scans.length === 0 ? (
        <p>The server returned no document scans for this query.</p>
      ) : (
        <>
          {!scans.some((scan) => scan.sql) && (
            <p>Parameterized SQL is visible to project administrators only.</p>
          )}
          {numberedScans(scans).map(({ id, scan, number }) => (
            <Scan key={id} scan={scan} number={number} />
          ))}
        </>
      )}
    </details>
  );
});

function numberedScans(scans: readonly GroqExplainScan[]) {
  const counts = new Map<string, number>();
  return scans.map((scan, offset) => {
    const signature = `${scan.coverage}:${scan.fallback ?? ""}:${scan.sql ?? ""}`;
    const seen = (counts.get(signature) ?? 0) + 1;
    counts.set(signature, seen);
    return { id: `${signature}#${seen}`, number: offset + 1, scan };
  });
}

function Scan({ scan, number }: { scan: GroqExplainScan; number: number }) {
  const meta = coverageMeta[scan.coverage];
  return (
    <section className="groq-scan" aria-label={`Scan ${number}`}>
      <div className="flex flex-wrap items-center gap-2">
        <strong>Scan {number}</strong>
        <Badge tone={meta.tone}>{meta.label}</Badge>
        <dl className="scan-stages">
          {operations.map((operation) => {
            const pushed = meta.pushed.includes(operation);
            return (
              <div key={operation}>
                <dt>{operation}</dt>
                <dd data-pushed={pushed}>{pushed ? "SQL" : "Rust"}</dd>
              </div>
            );
          })}
        </dl>
        {scan.sql && (
          <div className="ml-auto">
            <CopyButton value={scan.sql} label={`Copy SQL for scan ${number}`} />
          </div>
        )}
      </div>
      {scan.fallback && (
        <Alert tone="warning" role="note" title={`Fallback: ${scan.fallback}`}>
          {fallbackCopy[scan.fallback]}
        </Alert>
      )}
      {scan.sql && (
        <pre>
          <Highlight language="sql" source={scan.sql} />
        </pre>
      )}
    </section>
  );
}

export const ResultViewer = memo(function ResultViewer({
  value,
  restore,
}: {
  value: unknown;
  restore?: () => void;
}) {
  const formatted = useMemo(() => JSON.stringify(value, null, 2) ?? "null", [value]);
  const [expandedFor, setExpandedFor] = useState<string | null>(null);
  const truncated = expandedFor !== formatted && formatted.length > previewLimit;
  return (
    <section className="result-pane" aria-label="JSON result">
      <div className="groq-bar">
        Result
        <span>{resultSummary(value)}</span>
        <CopyButton value={formatted} label="Copy result JSON" />
      </div>
      {restore && (
        <div className="groq-restore">
          <span role="status">Last run · Inputs changed</span>
          <Button size="sm" variant="ghost" onClick={restore}>
            <Undo2 aria-hidden />
            Restore last run
          </Button>
        </div>
      )}
      {truncated && (
        <Button variant="secondary" size="sm" onClick={() => setExpandedFor(formatted)}>
          Show full result
        </Button>
      )}
      <pre>
        <Highlight
          language="json"
          source={truncated ? formatted.slice(0, previewLimit) : formatted}
        />
        {truncated && "\n…"}
      </pre>
    </section>
  );
});
