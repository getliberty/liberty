import { MutationObserver, type MutationOptions, type QueryClient } from "@tanstack/react-query";
import { vi } from "vitest";
import { createSession } from "@/app/session";
import type { PrincipalStanding } from "@/generated/types.gen";

export const origin = "https://admin.example.test";
export const success = (result: unknown) =>
  Response.json({ result }, { headers: { "X-Liberty-Session": "active" } });

/** Explicit grants for tests that exercise project-only actions. */
export function projectStanding(
  reads: string[],
  writes: string[] = [],
  projects = ["p1"],
): PrincipalStanding {
  const grant = (command: string) => ({
    command,
    needs: { level: "project", role: "administrator" } as const,
  });
  return {
    kind: "user",
    id: "operator",
    instanceAdmin: false,
    organizations: [],
    projects: projects.map((project) => ({
      project,
      roles: ["administrator"],
      assignableRoles: ["administrator", "viewer"],
      reads,
      writes,
    })),
    readRequirements: reads.map(grant),
    writeRequirements: writes.map(grant),
  };
}

export function harness() {
  const request = vi.fn<(request: Request) => Promise<Response>>();
  const expired = vi.fn();
  const session = createSession(origin, "active", request, expired);
  return { ...session, request, expired };
}

const stamped = { headers: { "X-Liberty-Session": "active" } };
export const planned = (plan: unknown) => Response.json({ plan }, stamped);
export const refused = (body: unknown, status = 409) => Response.json(body, { ...stamped, status });

/** Runs a mutation the way `useMutation` does, through the session's mutation cache. */
export function run<T, E, V>(
  queryClient: QueryClient,
  options: MutationOptions<T, E, V>,
  variables: V,
) {
  return new MutationObserver(queryClient, options).mutate(variables);
}
