import { afterEach, expect, it, vi } from "vitest";
import { createAccess } from "@/app/access";
import { authenticate } from "@/app/transport";

function harness() {
  const request = vi.fn<typeof fetch>();
  vi.stubGlobal("fetch", request);
  const notify = vi.fn();
  const access = createAccess("https://admin.example.test", notify);
  return { request, notify, access };
}

function admitted() {
  return new Response(null, {
    status: 204,
    headers: { "X-Liberty-Session": "active", "X-Liberty-Version": "1.2.3" },
  });
}

afterEach(() => vi.unstubAllGlobals());

it("uses the same credential policy for session requests without putting secrets in URLs", async () => {
  const { request, notify, access } = harness();
  request.mockResolvedValueOnce(admitted());
  await access.login("admin@example.test", "sensitive");
  expect(request).toHaveBeenCalledWith(
    "/console/api/v1/auth/login",
    expect.objectContaining({
      method: "POST",
      cache: "no-store",
      credentials: "same-origin",
      redirect: "error",
      headers: { "X-Liberty-Console": "1", "Content-Type": "application/json" },
      body: JSON.stringify({ email: "admin@example.test", password: "sensitive" }),
    }),
  );
  expect(access.snapshot()).toMatchObject({ kind: "ready", version: "1.2.3" });
  expect(notify).toHaveBeenCalledOnce();
  request.mockResolvedValueOnce(new Response(null, { status: 401 }));
  await access.refresh();
  expect(access.snapshot()).toEqual({ kind: "signed-out" });
  expect(notify).toHaveBeenCalledOnce();
});

it("discards the workspace immediately and requires a confirmed logout", async () => {
  const { request, notify, access } = harness();
  request.mockResolvedValueOnce(admitted());
  await access.refresh();
  const state = access.snapshot();
  if (state.kind !== "ready") throw new Error("Expected active workspace");
  const dispose = vi.spyOn(state.workspace, "dispose");
  request.mockRejectedValueOnce(new Error("sensitive"));
  const ending = access.logout();
  expect(dispose).toHaveBeenCalledOnce();
  expect(access.snapshot().kind).toBe("pending");
  await ending;
  expect(access.snapshot().kind).toBe("logout-failed");
  expect(notify).not.toHaveBeenCalled();
  request.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await access.logout();
  expect(access.snapshot().kind).toBe("signed-out");
  expect(notify).toHaveBeenCalledOnce();
});

it("does not restore access from a preflight overtaken by logout", async () => {
  const { request, access } = harness();
  const check = Promise.withResolvers<Response>();
  request
    .mockReturnValueOnce(check.promise)
    .mockResolvedValueOnce(new Response(null, { status: 204 }));
  const refresh = access.refresh();
  await access.logout();
  check.resolve(admitted());
  await refresh;
  expect(access.snapshot().kind).toBe("signed-out");
});

it.each([200, 204, 401, 403, 429, 500])(
  "fails closed on login without a session stamp, HTTP %i",
  async (status) => {
    const { request } = harness();
    request.mockResolvedValueOnce(new Response(status === 204 ? null : "private body", { status }));
    const result = await authenticate({
      action: "login",
      credentials: { email: "user@example.test", password: "private password" },
    });
    expect(result.kind).toBe("failed");
    expect(JSON.stringify(result)).not.toContain("private");
  },
);

it.each([204, 503])("keeps a logout result ahead of cross-tab checks, HTTP %i", async (status) => {
  const { request, access, notify } = harness();
  const logout = Promise.withResolvers<Response>();
  request.mockReturnValueOnce(logout.promise).mockResolvedValueOnce(admitted());
  const ending = access.logout();
  const checking = access.refresh();
  logout.resolve(new Response(null, { status }));
  await Promise.all([ending, checking]);
  if (status !== 204) await access.refresh();
  expect(request).toHaveBeenCalledOnce();
  expect(access.snapshot().kind).toBe(status === 204 ? "signed-out" : "logout-failed");
  expect(notify).toHaveBeenCalledTimes(status === 204 ? 1 : 0);
});

it("checks a cross-tab change after the login response sets its cookie", async () => {
  const { request, access, notify } = harness();
  const login = Promise.withResolvers<Response>();
  request
    .mockReturnValueOnce(login.promise)
    .mockResolvedValueOnce(new Response(null, { status: 401 }));
  const entering = access.login("admin@example.test", "sensitive");
  const checking = access.refresh();
  expect(request).toHaveBeenCalledOnce();
  login.resolve(admitted());
  await Promise.all([entering, checking]);
  expect(access.snapshot().kind).toBe("signed-out");
  expect(notify).toHaveBeenCalledOnce();
});

it.each([403, 503])("keeps sign-out available after session check HTTP %i", async (status) => {
  const { request, access } = harness();
  request
    .mockResolvedValueOnce(new Response(null, { status }))
    .mockResolvedValueOnce(new Response(null, { status: 204 }));
  await access.refresh();
  expect(access.snapshot().kind).toBe("check-failed");
  await access.logout();
  expect(access.snapshot().kind).toBe("signed-out");
});
