import type { ReactNode } from "react";

/** One part of an open record: a short heading, what it does, and its controls. */
export function DetailSection(props: {
  title: string;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="grid gap-2">
      <h4 className="text-[0.8125rem] font-semibold tracking-tight">{props.title}</h4>
      {props.description && (
        <p className="max-w-prose text-[0.8125rem] text-muted-foreground">{props.description}</p>
      )}
      {props.children}
    </section>
  );
}

/** What a record is, as term and value pairs in two aligned columns. */
export function Facts(props: { children: ReactNode }) {
  return (
    <dl className="grid grid-cols-[6.5rem_minmax(0,1fr)] items-baseline gap-x-3 gap-y-2 text-[0.8125rem]">
      {props.children}
    </dl>
  );
}

export function Fact(props: { term: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{props.term}</dt>
      <dd className="min-w-0">{props.children}</dd>
    </>
  );
}
