import { corsListOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";

/** A project's allowed origins, oldest first: the command answers them all at once. */
export function origins(client: Client, project: string) {
  return corsListOptions({ client, body: { project } });
}
