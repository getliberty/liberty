import { useQueryClient, useQueryErrorResetBoundary } from "@tanstack/react-query";
import { type ErrorComponentProps, Link, notFound, useRouter } from "@tanstack/react-router";
import { Lock, RotateCw, SearchX, TriangleExclamationPoint } from "lucide-react";
import { type ReactNode, useLayoutEffect } from "react";
import { ConsoleError, diagnostic } from "@/app/session";
import { useSectionAccess } from "@/app/shell/section-access";
import { roleName, roleNeeded } from "@/features/me/access";
import { Button, buttonClass } from "@/ui/button";
import { SkeletonOutline } from "@/ui/skeleton";

// A stable ref focuses the new heading once, without stealing focus on a refetch.
function focusHeading(heading: HTMLHeadingElement | null) {
  heading?.focus();
}

export function PageHeading({ children }: { children: string }) {
  useLayoutEffect(() => {
    const original = document.title;
    document.title = `${children} · ${original}`;
    return () => {
      document.title = original;
    };
  }, [children]);
  return (
    <h1
      tabIndex={-1}
      ref={focusHeading}
      className="text-2xl font-semibold tracking-[-0.045em] wrap-anywhere outline-none sm:text-[1.8125rem]"
    >
      {children}
    </h1>
  );
}

/** The server says the resource is not there: its cached copy must not outlive it. */
export function missingResource(error: unknown) {
  return error instanceof ConsoleError && error.status === 404;
}

/** A whole view that could not be shown: what happened and the way on. */
function Notice(props: { icon: ReactNode; title: string; body: string; children: ReactNode }) {
  return (
    <div className="mx-auto grid max-w-md justify-items-start gap-3 py-16">
      <span className="flex size-10 items-center justify-center rounded-full bg-muted text-muted-foreground [&_svg]:size-5">
        {props.icon}
      </span>
      <PageHeading>{props.title}</PageHeading>
      <p className="text-muted-foreground">{props.body}</p>
      <div className="mt-1 flex flex-wrap gap-2">{props.children}</div>
    </div>
  );
}

/**
 * A view the server did not show. The console never learns why from the answer: a refusal reads
 * like an absent resource. When `principal.me` says your roles do not open the section, the page
 * names the role that does; otherwise it stays generic.
 */
export function Unavailable() {
  const { section, access } = useSectionAccess();
  if (access.kind === "pending") return <Pending />;
  if (section && access.kind === "needs-role") {
    const role = access.role;
    const admin = role.level === "organization" ? "An organization" : "A project";
    return (
      <Notice
        icon={<Lock aria-hidden />}
        title={roleNeeded(role)}
        body={`Your roles here do not open ${section.label}. ${admin} administrator can give you the ${roleName(role)} role.`}
      >
        <Link to="/projects" className={buttonClass({ variant: "secondary" })}>
          All projects
        </Link>
      </Notice>
    );
  }
  return (
    <Notice
      icon={<SearchX aria-hidden />}
      title="Page unavailable"
      body="Check the address or choose a project you have access to."
    >
      <Link to="/projects" className={buttonClass({ variant: "secondary" })}>
        All projects
      </Link>
    </Notice>
  );
}

export function LoadError({ error }: ErrorComponentProps) {
  const router = useRouter();
  const client = useQueryClient();
  const boundary = useQueryErrorResetBoundary();
  if (missingResource(error)) return <Unavailable />;

  async function retry() {
    // Background errors may still have fresh cached data. Let route loaders
    // refresh only failed reads, without racing a second automatic refetch.
    await client.invalidateQueries({
      predicate: (query) => query.state.status === "error",
      refetchType: "none",
    });
    boundary.reset();
    await router.invalidate();
  }

  return (
    <section role="alert">
      <Notice
        icon={<TriangleExclamationPoint aria-hidden />}
        title="Couldn’t load this view"
        body={diagnostic("Check your connection and try again.", error)}
      >
        <Button onClick={retry}>
          <RotateCw aria-hidden />
          Try again
        </Button>
        <Link to="/projects" className={buttonClass({ variant: "secondary" })}>
          All projects
        </Link>
      </Notice>
    </section>
  );
}

/** While a view's reads load: its outline, announced once. */
export function Pending() {
  return (
    <SkeletonOutline
      label="Loading"
      className="grid gap-4"
      shapes={["h-7 w-56", "h-4 w-80 max-w-full", "mt-3 h-40 w-full"]}
    />
  );
}

export async function loadResource(...reads: Promise<unknown>[]) {
  try {
    await Promise.all(reads);
  } catch (error) {
    if (missingResource(error)) throw notFound();
    throw error;
  }
}
