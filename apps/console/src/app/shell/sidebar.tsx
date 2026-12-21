import "./navigation.css";
import { useInfiniteQuery } from "@tanstack/react-query";
import { Link, useParams, useRouteContext } from "@tanstack/react-router";
import { FolderClosed, FolderOpen, RotateCw, X } from "lucide-react";
import { useContext } from "react";
import { OrganizationName } from "@/app/shell/organization-names";
import { readAccess } from "@/features/me/access";
import type { CommandName } from "@/features/me/commands";
import { projects } from "@/features/projects/queries";
import type { PrincipalStanding } from "@/generated/types.gen";
import { Button, IconButton } from "@/ui/button";
import { SkeletonOutline } from "@/ui/skeleton";
import { Wordmark } from "./brand";
import { useCachedNames } from "./cached";
import { CompactNavigation, GatedEntry, NavLink } from "./nav-link";
import { groupProjects } from "./project-tree";
import { hasInstanceAccess, useStanding } from "./section-access";
import {
  directorySections,
  organizationOverview,
  organizationSections,
  projectSections,
  type Section,
} from "./sections";

// Opening a record changes the search string, but keeps its section active.
const currentPath = { exact: true, includeSearch: false };

/**
 * Where you are and where you can go: organizations, their projects and each one's sections.
 * A section your roles do not open shows closed with the role it needs; one no role opens, such
 * as management activity without instance administration, is hidden.
 */
export function Sidebar(props: { onNavigate?: () => void }) {
  const standingRead = useStanding();
  const close = props.onNavigate;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-14 shrink-0 items-center justify-between px-5">
        <Link
          to="/"
          onClick={close}
          className="nav-logo flex shrink-0 rounded-md"
          aria-label="Liberty Console home"
        >
          <Wordmark />
        </Link>
        {close && (
          <IconButton aria-label="Close navigation" onClick={close}>
            <X aria-hidden />
          </IconButton>
        )}
      </div>
      <nav
        aria-label="Console"
        className="grid min-h-0 flex-1 content-start grid-cols-1 gap-4 overflow-y-auto px-2.5 pt-2 pb-6"
      >
        <Directories instanceVisible={hasInstanceAccess(standingRead)} onNavigate={close} />
        <ProjectTree standing={standingRead.data?.result} onNavigate={close} />
      </nav>
    </div>
  );
}

function ProjectTree({ standing, onNavigate }: { standing: Standing; onNavigate?: () => void }) {
  const { api } = useRouteContext({ from: "__root__" });
  const { projectId, orgId } = useParams({ strict: false });
  const compact = useContext(CompactNavigation);
  const names = useCachedNames({ projectId });
  const currentOrganization = orgId ?? names.project?.organizationId;
  // The first page only: the Projects view pages through the rest, and "All projects" shows
  // only when the server answered a row beyond it.
  const listed = useInfiniteQuery({ ...projects(api), throwOnError: false });
  const page = listed.data?.pages[0]?.result ?? [];
  const groups = groupProjects(
    names.project && !page.some(({ id }) => id === projectId) ? [...page, names.project] : page,
    currentOrganization,
  ).filter(
    (group) => !compact || !currentOrganization || group.organization === currentOrganization,
  );
  return (
    <>
      {!compact && listed.isPending && <TreeSkeleton />}
      {listed.isError && <ProjectRetry retry={() => listed.refetch()} />}
      {groups.map((group) => (
        <div key={group.organization} className="grid grid-cols-1 gap-0.5">
          <OrganizationEntry
            id={group.organization}
            current={group.organization === currentOrganization}
            standing={standing}
            onNavigate={onNavigate}
          />
          {group.projects
            .filter((p) => !compact || !projectId || p.id === projectId)
            .map((listedProject) => (
              <ProjectEntry
                key={listedProject.id}
                id={listedProject.id}
                name={listedProject.displayName}
                organization={group.organization}
                current={listedProject.id === projectId}
                standing={standing}
                onNavigate={onNavigate}
              />
            ))}
        </div>
      ))}
      {!compact && listed.hasNextPage && (
        <Link to="/projects" onClick={onNavigate} className="text-link px-2 text-[0.8125rem]">
          All projects
        </Link>
      )}
    </>
  );
}

function Directories({
  instanceVisible,
  onNavigate,
}: {
  instanceVisible: boolean;
  onNavigate?: () => void;
}) {
  return (
    <div className="grid gap-1 border-b border-sidebar-border pb-4">
      {directorySections.map((section) => {
        const { to } = section;
        const { instanceOnly } = section;
        if (instanceOnly && !instanceVisible) return null;
        return (
          <NavLink
            key={to}
            to={to}
            activeOptions={currentPath}
            preload={instanceOnly ? false : undefined}
            onClick={onNavigate}
          >
            <SectionLabel {...section} />
          </NavLink>
        );
      })}
    </div>
  );
}

type Standing = PrincipalStanding | undefined;

function OrganizationEntry(props: {
  id: string;
  current: boolean;
  standing: Standing;
  onNavigate?: () => void;
}) {
  const access = (read: CommandName) =>
    readAccess(props.standing, { organization: props.id }, read);
  const heading = "font-medium";
  const OrganizationIcon = organizationOverview.icon;
  const name = (
    <>
      <OrganizationIcon aria-hidden />
      <span className="truncate">
        <OrganizationName id={props.id} />
      </span>
    </>
  );
  return (
    <>
      <GatedEntry access={access(organizationOverview.read)} className={heading} label={name}>
        <NavLink
          to="/organizations/$orgId"
          params={{ orgId: props.id }}
          activeOptions={currentPath}
          onClick={props.onNavigate}
          className={heading}
        >
          {name}
        </NavLink>
      </GatedEntry>
      {props.current &&
        organizationSections.slice(1).map((section) => {
          const label = <SectionLabel {...section} />;
          return (
            <GatedEntry
              key={section.routeId}
              access={access(section.read)}
              className="pl-9"
              label={label}
            >
              <NavLink
                to={section.to}
                activeOptions={currentPath}
                params={{ orgId: props.id }}
                onClick={props.onNavigate}
                className="pl-9"
              >
                {label}
              </NavLink>
            </GatedEntry>
          );
        })}
    </>
  );
}

/** A project: a link, or once open, its name over its sections. */
function ProjectEntry(props: {
  id: string;
  name: string;
  organization: string;
  current: boolean;
  standing: Standing;
  onNavigate?: () => void;
}) {
  const name = <span className="truncate">{props.name || props.id}</span>;
  if (!props.current) {
    return (
      <NavLink
        to="/projects/$projectId"
        params={{ projectId: props.id }}
        onClick={props.onNavigate}
        className="pl-4"
      >
        <FolderClosed aria-hidden />
        {name}
      </NavLink>
    );
  }
  return (
    <>
      <span className="nav-project flex h-10 min-w-0 items-center gap-2.5 pr-2 pl-4 text-[0.8125rem] font-semibold lg:h-8">
        <FolderOpen aria-hidden className="size-4 shrink-0 stroke-[1.75] text-muted-foreground" />
        {name}
      </span>
      <div className="nav-sections ml-6 grid grid-cols-1 gap-0.5 border-l border-sidebar-border pl-2">
        {projectSections.map((section) => {
          const { to, routeId, read } = section;
          const target = { project: props.id, organization: props.organization };
          const content = <SectionLabel {...section} />;
          return (
            <GatedEntry
              key={routeId}
              access={readAccess(props.standing, target, read)}
              label={content}
            >
              <NavLink
                to={to}
                params={{ projectId: props.id }}
                activeOptions={currentPath}
                onClick={props.onNavigate}
              >
                {content}
              </NavLink>
            </GatedEntry>
          );
        })}
      </div>
    </>
  );
}

function SectionLabel({ icon: Icon, label }: Section) {
  return (
    <>
      <Icon aria-hidden />
      <span className="truncate">{label}</span>
    </>
  );
}

function TreeSkeleton() {
  return (
    <SkeletonOutline
      label="Loading projects"
      className="grid gap-2.5 px-2"
      shapes={["h-3.5 w-24", "h-3.5 w-36", "h-3.5 w-32"]}
    />
  );
}

function ProjectRetry({ retry }: { retry: () => void }) {
  const message = "Projects could not load.";
  return useContext(CompactNavigation) ? (
    <IconButton title={message} aria-label={`${message} Try again`} onClick={retry}>
      <RotateCw aria-hidden />
    </IconButton>
  ) : (
    <div role="alert" className="grid gap-2 px-2 text-[0.8125rem] text-muted-foreground">
      {message}
      <Button variant="secondary" size="sm" onClick={retry}>
        Try again
      </Button>
    </div>
  );
}
