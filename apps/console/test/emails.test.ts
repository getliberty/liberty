import { readdir, readFile } from "node:fs/promises";
import { expect, it } from "vitest";
import { compile } from "../emails/templates";

it("keeps the embedded mail artifacts current and removes retired templates", async () => {
  const built = await compile();
  expect((await readdir("emails/generated")).sort()).toEqual(Object.keys(built).sort());
  for (const [file, contents] of Object.entries(built)) {
    expect(
      await readFile(`emails/generated/${file}`, "utf8"),
      "Regenerate with pnpm emails:build",
    ).toBe(contents);
  }
});

it("carries the same fields in both parts and keeps secrets out of links and previews", async () => {
  const built = await compile();
  for (const [name, fields] of Object.entries({
    invitation: ["code", "expires", "link", "project"],
    administrator: ["code", "expires", "link"],
    alert: ["detail", "link", "title"],
  })) {
    for (const suffix of ["html", "txt"]) {
      const part = built[`${name}.${suffix}`] ?? "";
      expect([...part.matchAll(/\{\{(\w+)\}\}/g)].map((match) => match[1]).sort()).toEqual(fields);
      if (suffix === "txt") {
        expect(part).toContain("\n{{link}}\n");
        continue;
      }
      expect(part.match(/href="[^"]+"/g)).toEqual(['href="{{link}}"']);
      expect(part.match(/src="[^"]+"/g)).toEqual(['src="cid:mark@liberty"']);
      expect(part).not.toMatch(/<script|url\(|var\(--|<div data-skip-in-text[^>]*>[^<]*\{\{/);
    }
  }
  expect(built["invitation.txt"]).toContain("\n{{code}}\n");
});
