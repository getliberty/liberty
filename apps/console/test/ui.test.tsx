import { Inbox } from "lucide-react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { ThemeSwitch } from "@/app/theme/theme-switch";
import { Alert } from "@/ui/alert";
import { Badge } from "@/ui/badge";
import { Button, IconButton } from "@/ui/button";
import { Checkbox } from "@/ui/checkbox";
import { EmptyState } from "@/ui/empty-state";
import { Field } from "@/ui/field";
import { Ident } from "@/ui/ident";
import { Input } from "@/ui/input";
import { RelativeTime } from "@/ui/relative-time";
import { Select } from "@/ui/select";
import { Skeleton } from "@/ui/skeleton";
import { Table, TableColumns, TableSkeleton } from "@/ui/table";
import { bare } from "./markup";

const html = (node: React.ReactNode) => bare(renderToStaticMarkup(node));

describe("primitives", () => {
  it("never submits a form by accident and names its variant", () => {
    expect(html(<Button>Save</Button>)).toBe(
      '<button type="button" data-variant="primary">Save</button>',
    );
    expect(
      html(
        <Button type="submit" variant="destructive">
          Delete
        </Button>,
      ),
    ).toBe('<button type="submit" data-variant="destructive">Delete</button>');
  });

  it("gives an icon-only button its label", () => {
    expect(html(<IconButton aria-label="Open navigation">x</IconButton>)).toContain(
      'aria-label="Open navigation"',
    );
  });

  it("links a field's label, hint and error to its control", () => {
    const markup = html(
      <Field label="Email" hint="We never share it." error="Enter an address.">
        {(control) => <Input {...control} />}
      </Field>,
    );
    const id = /<label for="([^"]+)">Email<\/label>/.exec(markup)?.[1];
    expect(id).toBeTruthy();
    expect(markup).toContain(
      `<input id="${id}" aria-describedby="${id}-error ${id}-hint" aria-invalid="true"/>`,
    );
    expect(markup).toContain(`<span id="${id}-error" role="alert">Enter an address.</span>`);
  });

  it("keeps a select's disabled options real options", () => {
    const markup = html(
      <Select aria-label="Role" defaultValue="a">
        <option value="a">A</option>
        <option value="b" disabled>
          B
        </option>
      </Select>,
    );
    expect(markup).toContain('<select aria-label="Role">');
    expect(markup).toContain('<option value="b" disabled="">B</option>');
  });

  it("names a checkbox by its text and states whether it is ticked", () => {
    const markup = html(
      <Checkbox checked onCheckedChange={vi.fn()}>
        Allow credentials
      </Checkbox>,
    );
    expect(markup).toMatch(
      /role="checkbox"[^>]* aria-checked="true"[^>]* aria-labelledby="([^"]+)".*<span id="\1">Allow credentials<\/span>/,
    );
  });

  it("announces alerts by their role", () => {
    expect(
      html(
        <Alert tone="destructive" role="alert">
          Failed.
        </Alert>,
      ),
    ).toContain('<div role="alert" data-tone="destructive">');
    expect(
      html(
        <Alert tone="warning" role="note">
          Careful.
        </Alert>,
      ),
    ).toContain('role="note"');
  });

  it("names a table, its columns and an unnamed actions column", () => {
    const markup = html(
      <Table aria-label="Tokens">
        <TableColumns columns={["Token", ""]} />
        <TableSkeleton columns={2} rows={1} />
      </Table>,
    );
    expect(markup).toContain('<table aria-label="Tokens">');
    expect(markup).toContain('<th scope="col">Token</th>');
    expect(markup).toContain('<th scope="col"><span>Actions</span></th>');
    expect(markup).toContain('<tbody aria-busy="true">');
  });

  it("hides decorative shapes and icons from assistive tech", () => {
    expect(html(<Skeleton />)).toBe('<span aria-hidden="true"></span>');
    const empty = renderToStaticMarkup(<EmptyState icon={Inbox} title="Nothing yet." />);
    expect(empty).toMatch(/<svg[^>]*aria-hidden="true"/);
    expect(empty).toContain("Nothing yet.");
  });

  it("labels an id's copy button with what it copies", () => {
    const markup = html(<Ident value="r0123" label="token id" />);
    expect(markup).toContain("<code>r0123</code>");
    expect(markup).toContain('aria-label="Copy token id r0123"');
  });

  it("shows a relative time on a focusable element that holds the exact instant", () => {
    const markup = html(
      <RelativeTime at="2026-12-14T12:00:00Z" now={Date.parse("2026-12-17T12:00:00Z")} />,
    );
    expect(markup).toMatch(
      /<time tabindex="0" dateTime="2026-12-14T12:00:00Z"[^>]*>3 days ago<\/time>/,
    );
  });

  it("labels a badge's tone for styling only, keeping its text", () => {
    expect(html(<Badge tone="warning">public</Badge>)).toBe(
      '<span data-tone="warning">public</span>',
    );
  });
});

describe("theme switch", () => {
  it("offers the three themes as a named radio group with the current one checked", () => {
    const store = createThemeStore({
      storage: { getItem: () => "dark", setItem: vi.fn() },
      media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
      root: { dataset: {}, style: { colorScheme: "" } },
    });
    const markup = html(
      <ThemeContext value={store}>
        <ThemeSwitch />
      </ThemeContext>,
    );
    expect(markup).toContain("<fieldset><legend>Theme</legend>");
    for (const [value, label] of [
      ["system", "System"],
      ["light", "Light"],
      ["dark", "Dark"],
    ]) {
      expect(markup).toMatch(
        new RegExp(
          `<input type="radio" name="liberty-theme"[^>]* value="${value}"/><span>${label}</span>`,
        ),
      );
    }
    expect(markup).toContain('checked="" value="dark"');
    expect(markup.match(/checked=""/g)).toHaveLength(1);
  });
});
