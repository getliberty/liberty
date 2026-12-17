export function MetricsNote() {
  return (
    <details className="text-xs leading-relaxed text-muted-foreground">
      <summary className="w-fit cursor-pointer rounded-sm py-1 font-medium hover:text-foreground">
        About these figures
      </summary>
      <p className="mt-1 max-w-prose">
        Resource counts come from the database. For cache hits and listener lag, see the
        OpenTelemetry dashboards under “Metrics” in <code>deploy/README.md</code>.
      </p>
    </details>
  );
}
