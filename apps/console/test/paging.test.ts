import { InfiniteQueryObserver } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { askedRows, listPage, nextCursor, shownPages } from "@/features/paging";
import { projects } from "@/features/projects/queries";
import { harness, success } from "./query-harness";

const rows = (count: number) =>
  Array.from({ length: count }, (_, n) => ({
    id: `p${String(n).padStart(3, "0")}`,
    organizationId: "acme",
    displayName: "",
    contentMcpPolicy: "drafts",
  }));

describe("paged lists", () => {
  it("offers no further page after one project, without an empty request", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(success(rows(1)));
    await queryClient.fetchInfiniteQuery(projects(api));
    const observer = new InfiniteQueryObserver(queryClient, projects(api));
    const result = observer.getCurrentResult();
    expect(result.hasNextPage).toBe(false);
    expect(result.data?.pages[0]?.result).toHaveLength(1);
    expect(request).toHaveBeenCalledOnce();
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ limit: askedRows() });
  });

  it("offers no further page when the last page is exactly full", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(success(rows(listPage)));
    await queryClient.fetchInfiniteQuery(projects(api));
    const result = new InfiniteQueryObserver(queryClient, projects(api)).getCurrentResult();
    expect(result.hasNextPage).toBe(false);
    expect(result.data?.pages[0]?.result).toHaveLength(listPage);
  });

  it("shows a full page and offers the next one when the server answered a row beyond it", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(success(rows(askedRows())));
    await queryClient.fetchInfiniteQuery(projects(api));
    const result = new InfiniteQueryObserver(queryClient, projects(api)).getCurrentResult();
    expect(result.hasNextPage).toBe(true);
    expect(result.data?.pages[0]?.result).toHaveLength(listPage);
  });

  it("resumes after the last shown row", () => {
    const page = rows(askedRows());
    expect(nextCursor(page, ({ id }) => id)).toBe(page[listPage - 1]?.id);
    expect(nextCursor(rows(listPage), ({ id }) => id)).toBeUndefined();
    const data = { pages: [{ result: page }], pageParams: [undefined] };
    expect(shownPages(data).pages[0]?.result).toEqual(page.slice(0, listPage));
  });
});
