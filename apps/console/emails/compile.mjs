import { mkdir, writeFile } from "node:fs/promises";
import { runnerImport } from "vite";

const {
  module: { compile },
} = await runnerImport("./emails/templates.tsx", { configFile: false });
const preview = process.argv.includes("--preview");
const target = preview ? "dist/emails" : "emails/generated";
await mkdir(target, { recursive: true });
for (const [file, body] of Object.entries(await compile(preview))) {
  const path = `${target}/${file}`;
  await writeFile(path, body);
  console.info(path);
}
