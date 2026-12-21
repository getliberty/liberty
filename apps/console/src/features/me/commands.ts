import type contract from "../../../codegen/openapi.json";

/**
 * A command of the Console API (`cors.list`), read from the contract the client is generated
 * from, so a misspelt or removed command fails the type check. Types only: nothing is bundled.
 */
export type CommandName = keyof (typeof contract)["paths"] extends infer Path
  ? Path extends `${string}/commands/${infer Name}`
    ? Name
    : never
  : never;
