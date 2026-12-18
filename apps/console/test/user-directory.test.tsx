// @vitest-environment happy-dom
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { diagnostic } from "@/app/session";
import { AccountDetail, profile } from "@/features/users/account";
import { type Account, users } from "@/features/users/directory";
import { click, openConsole, settle, typeInto } from "./console-dom";
import { harness, planned, projectStanding, refused, success } from "./query-harness";
import { planOf } from "./write-harness";

const account: Account = {
  userId: "u-alex",
  email: "alex@example.test",
  name: "Alex",
  createdAt: "2026-10-19T13:00:00Z",
  disabledAt: null,
  instanceAdmin: true,
  grantedAt: "2026-10-19T14:00:00Z",
  grantedBy: "operator",
  organizationCount: 1,
  projectCount: 2,
};

it("filters accounts server-side without adding search terms to the address", async () => {
  const session = harness();
  session.request.mockResolvedValueOnce(success([account]));
  const options = users(session.api, account.email, true);
  const data = await session.queryClient.fetchInfiniteQuery(options);
  expect(data.pages[0]?.result).toEqual([account]);
  const sent = session.request.mock.calls[0]?.[0];
  expect(sent?.url).toMatch(/commands\/user.list$/);
  expect(await sent?.json()).toMatchObject({ adminsOnly: true, search: account.email });
  expect(options.gcTime).toBe(0);
  expect(profile(account).secondary).toBe("1 organization · 2 projects");
  const markup = renderToStaticMarkup(<AccountDetail user={account} />);
  expect(markup).toContain("Granted by");
  expect(markup).toContain("operator");
  session.dispose();
});

it.each(["9c54d30a-4213-4f3c-a66c-a33f0b5937cd", "private@example.test"])(
  "shows only safe diagnostic IDs on server errors",
  async (id) => {
    const session = harness();
    session.request.mockResolvedValueOnce(
      new Response("secret", { status: 500, headers: { "x-request-id": id } }),
    );
    const options = users(session.api, "", false);
    await expect(session.queryClient.fetchInfiniteQuery(options)).rejects.toMatchObject({
      status: 500,
    });
    const message = diagnostic(
      "Try again.",
      session.queryClient.getQueryState(options.queryKey)?.error,
    );
    expect(message).toBe(id.includes("@") ? "Try again." : `Try again. Request ID ${id}`);
    session.dispose();
  },
);

it("keeps oversized UTF-8 and null characters out of directory queries and recovers inline", async () => {
  const searches: string[] = [];
  await openConsole("users", async (request) => {
    if (request.url.endsWith("principal.me"))
      return success({ ...projectStanding([]), instanceAdmin: true });
    if (request.url.endsWith("user.list")) {
      const { search } = await request.clone().json();
      if (search) searches.push(search);
      return success([account]);
    }
    return success([]);
  });
  const selector = 'input[aria-label="Search users"]';
  await settle(() => expect(document.querySelector(selector)).toBeTruthy());
  const input = document.querySelector<HTMLInputElement>(selector);
  if (!input) throw new Error("Missing user search");
  for (const [invalid, reason] of [
    ["é".repeat(128), "254 UTF-8 bytes"],
    ["abc\0d", "null characters"],
  ] as const) {
    await typeInto(input, invalid);
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(document.querySelector("[role=alert]")?.textContent).toContain(reason);
  }
  const accepted = "é".repeat(127);
  await typeInto(input, accepted);
  await settle(() => expect(searches).toEqual([accepted]));
  expect(input.getAttribute("aria-invalid")).toBe("false");
  expect(document.querySelector("[role=alert]")).toBeNull();
});

it("reviews administrator invitations and never puts their code in the URL or mutation cache", async () => {
  const requests: unknown[] = [];
  const code = "one-time-secret";
  const stale = "Sign out and sign in again before inviting an instance administrator.";
  const { router } = await openConsole("users", async (request) => {
    if (request.url.endsWith("principal.me"))
      return success({ ...projectStanding([]), instanceAdmin: true });
    if (request.url.endsWith("user.cancel_admin_invite")) {
      const { input, dryRun } = await request.clone().json();
      expect(input).toEqual({ email: "user@example.test" });
      return dryRun ? planned(planOf("user.cancel_admin_invite", "invite", {})) : success(null);
    }
    if (request.url.endsWith("user.invite_admin")) {
      const body = await request.clone().json();
      if (body.input.email === "stale@example.test")
        return refused({ code: "invalid", field: "email", message: stale }, 400);
      requests.push(body);
      return body.dryRun
        ? planned(planOf("user.invite_admin", "invite", { instanceAdmin: true }))
        : success({
            email: body.input.email,
            code,
            expiresAt: "2026-12-27T10:00:00Z",
            delivery: "failed",
          });
    }
    return success([]);
  });
  const button = (text: string) =>
    Array.from(document.querySelectorAll("button")).find((el) => el.textContent === text);
  await settle(() => expect(button("Invite administrator")).toBeTruthy());
  await click(button("Invite administrator"));
  const email = document.querySelector<HTMLInputElement>("form input[name=email]");
  if (!email) throw new Error("Missing invitee");
  await typeInto(email, "stale@example.test");
  await click(button("Review change"));
  await settle(() => expect(document.querySelector("form [role=alert]")?.textContent).toBe(stale));
  expect(email.getAttribute("aria-invalid")).toBe("true");
  await typeInto(email, "member@example.test");
  await click(button("Review change"));
  await settle(() => expect(button("Invite administrator")).toBeTruthy());
  await typeInto(email, "user@example.test");
  expect(button("Invite administrator")).toBeUndefined();
  await click(button("Review change"));
  await settle(() => expect(button("Invite administrator")).toBeTruthy());
  await click(button("Invite administrator"));
  const secret = () => document.querySelector<HTMLInputElement>('input[aria-label="Invite code"]');
  await settle(() => expect(secret()?.value).toBe(code));
  expect(document.body.textContent).toContain("Email delivery failed");
  expect(requests).toEqual([
    { input: { email: "member@example.test" }, dryRun: true },
    { input: { email: "user@example.test" }, dryRun: true },
    { input: { email: "user@example.test" }, dryRun: false },
  ]);
  expect(router.state.location.href).not.toContain(code);
  expect(
    JSON.stringify(
      router.options.context.queryClient
        .getMutationCache()
        .getAll()
        .map((item) => item.state),
    ),
  ).not.toContain(code);
  await click(button("Done"));
  expect(secret()).toBeNull();
  await click(button("Cancel a pending invitation"));
  const cancel = document.querySelector<HTMLInputElement>("form input[name=email]");
  if (!cancel) throw new Error("Missing cancellation field");
  await typeInto(cancel, "user@example.test");
  await click(button("Review change"));
  await settle(() => expect(button("Cancel invitation")).toBeTruthy());
  await click(button("Cancel invitation"));
  await settle(() => expect(document.body.textContent).toContain("Pending invitation canceled."));
  expect(secret()).toBeNull();
});

it("reviews a display name change, refreshes the directory and preserves the stable user ID", async () => {
  let name = account.name;
  await openConsole("users", async (request) => {
    if (request.url.endsWith("principal.me"))
      return success({ ...projectStanding([]), instanceAdmin: true });
    if (request.url.endsWith("user.list")) return success([{ ...account, name }]);
    if (request.url.endsWith("user.rename")) {
      const { input, dryRun } = await request.clone().json();
      expect(input).toEqual({ user: account.userId, name: "Renamed" });
      if (dryRun)
        return planned(planOf("user.rename", account.userId, { displayNameUpdated: true }));
      name = input.name;
      return success(input);
    }
    return success([]);
  });
  const row = () => document.querySelector('[role="option"]');
  await settle(() => expect(row()?.textContent).toContain("Alex"));
  await click(row());
  const nameInput = () => document.querySelector<HTMLInputElement>('input[name="name"]');
  await settle(() => expect(nameInput()?.value).toBe(account.name));
  const field = nameInput();
  if (!field) throw new Error("Missing display name");
  await typeInto(field, "  Renamed  ");
  const submit = () => document.querySelector('form[aria-label="Save name"] button[type=submit]');
  await click(submit());
  await settle(() => expect(submit()?.textContent).toBe("Save name"));
  await click(submit());
  await settle(() => expect(row()?.textContent).toContain("Renamed"));
  expect(document.body.textContent).toContain(account.userId);
});
