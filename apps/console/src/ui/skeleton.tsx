import { cn } from "./cn";

/** A placeholder shape; hidden from assistive tech, which hears the surrounding status instead. */
export function Skeleton({ className }: { className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "block animate-pulse rounded-md bg-muted motion-reduce:animate-none",
        className,
      )}
    />
  );
}

/**
 * While something loads: its outline as placeholder `shapes` (one class list each), announced once
 * as `label`.
 */
export function SkeletonOutline(props: {
  label: string;
  className?: string;
  shapes: readonly string[];
}) {
  return (
    <div role="status" aria-label={props.label} className={props.className}>
      {props.shapes.map((shape, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: placeholder shapes have no identity.
        <Skeleton key={index} className={shape} />
      ))}
    </div>
  );
}
