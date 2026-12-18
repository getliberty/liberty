import { onlineManager } from "@tanstack/react-query";
import { expect, it, vi } from "vitest";
import { createInvite } from "@/features/invitations/issue";
import { revokeMutation } from "@/features/invitations/revoke";
import { harness, run } from "./query-harness";

const input = { project: "p1", email: "ada@example.test", role: "editor" };

function hang(request: Request) {
  return new Promise<Response>((_resolve, reject) => {
    request.signal.addEventListener("abort", () => reject(request.signal.reason), { once: true });
  });
}

it("aborts a write in flight when the session ends", async () => {
  const { queryClient, api, request, dispose } = harness();
  request.mockImplementationOnce(hang);
  const reveal = vi.fn();
  const writing = run(queryClient, createInvite(api, queryClient, reveal), {
    input,
    dryRun: false,
  });
  const rejected = expect(writing).rejects.toThrow();
  await vi.waitFor(() => expect(request).toHaveBeenCalledOnce());
  dispose();
  await rejected;
  expect(request.mock.calls[0]?.[0].signal.aborted).toBe(true);
  expect(reveal).not.toHaveBeenCalled();
});

it("ends the session and aborts other writes when a write answers for another session", async () => {
  const { queryClient, api, request, expired } = harness();
  request
    .mockImplementationOnce(hang)
    .mockResolvedValueOnce(
      Response.json({ result: null }, { headers: { "X-Liberty-Session": "other" } }),
    );
  const reveal = vi.fn();
  const first = run(queryClient, createInvite(api, queryClient, reveal), { input, dryRun: false });
  const firstRejected = expect(first).rejects.toThrow();
  await vi.waitFor(() => expect(request).toHaveBeenCalledOnce());
  await expect(
    run(queryClient, revokeMutation(api, queryClient), { project: "p1", invite: "inv1" }),
  ).rejects.toThrow("Console access changed");
  await firstRejected;
  expect(expired).toHaveBeenCalledExactlyOnceWith(401);
  expect(request.mock.calls[0]?.[0].signal.aborted).toBe(true);
  expect(queryClient.getMutationCache().getAll()).toHaveLength(0);
  expect(reveal).not.toHaveBeenCalled();
});

it.each([401, 403])("ends the session when a write is refused with HTTP %i", async (status) => {
  const { queryClient, api, request, expired } = harness();
  request.mockResolvedValueOnce(new Response("private details", { status }));
  await expect(
    run(queryClient, createInvite(api, queryClient, vi.fn()), { input, dryRun: true }),
  ).rejects.toThrow("Console access");
  expect(expired).toHaveBeenCalledWith(status);
});

it("reports a failed write immediately instead of queuing it for reconnect", async () => {
  const { queryClient, api, request } = harness();
  const online = onlineManager.isOnline();
  try {
    onlineManager.setOnline(false);
    request.mockRejectedValue(new TypeError("Offline"));
    const attempt = run(queryClient, createInvite(api, queryClient, vi.fn()), {
      input,
      dryRun: false,
    });
    const rejected = expect(attempt).rejects.toThrow();
    await vi.waitFor(() => expect(request).toHaveBeenCalledOnce());
    await rejected;
    onlineManager.setOnline(true);
    await queryClient.resumePausedMutations();
    expect(request).toHaveBeenCalledOnce();
  } finally {
    onlineManager.setOnline(online);
  }
});
