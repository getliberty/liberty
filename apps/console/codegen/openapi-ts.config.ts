import { defineConfig } from "@hey-api/openapi-ts";

export default defineConfig({
  input: "./openapi.json",
  output: { path: "../src/generated", clean: true },
  plugins: [
    "@hey-api/typescript",
    "@hey-api/client-fetch",
    "valibot",
    { name: "@hey-api/sdk", validator: { request: "valibot", response: "valibot" } },
    {
      name: "@tanstack/react-query",
      $hooks: {
        operations: {
          getKind(operation) {
            switch (operation["x-liberty-effect"]) {
              case "read":
                return ["query"];
              case "write":
              case "destructive":
                return ["mutation"];
              default:
                throw new Error(`Unsupported console effect on ${operation.path}`);
            }
          },
        },
      },
    },
  ],
});
