// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import { PeopleList } from "@/features/members/people-list";
import { choose, click, mount, typeInto } from "./console-dom";

const profiles = [
  { id: "u1", name: "Jules Lane", email: "jl@example.test", role: "Editor" },
  { id: "u2", name: "Lee Lake", email: "ll@example.test", role: "Viewer" },
  { id: "u3", role: "Viewer" },
];
const search = () => {
  const field = document.querySelector<HTMLInputElement>("input[type=search]");
  if (!field) throw new Error("Missing people search");
  return field;
};
const options = () => [...document.querySelectorAll("[role=option]")].map((row) => row.textContent);
const base = {
  label: "Direct members",
  person: (item: (typeof profiles)[number]) => item,
  renderDetail: (item: (typeof profiles)[number]) => <span>{item.id}</span>,
  empty: "No members",
  selection: { selected: undefined, select: vi.fn() },
};

it("filters loaded people by name, email, id and role while keeping the page cursor reachable", async () => {
  const next = vi.fn();
  await mount(
    <PeopleList
      {...base}
      pages={[{ result: profiles }]}
      query={{ hasNextPage: true, isFetching: false, error: null, fetchNextPage: next }}
    />,
  );
  expect(search().placeholder).toContain("loaded");
  expect(options()).toHaveLength(3);
  expect(options()[0]).toContain("Jules Lane");
  expect(options()[0]).toContain("jl@example.test");
  expect(options()[2]).toContain("u3");
  await typeInto(search(), "jules");
  expect(options()).toHaveLength(1);
  await typeInto(search(), "ll@");
  expect(options()[0]).toContain("Lee Lake");
  await typeInto(search(), "u3");
  expect(options()[0]).toContain("u3");
  await choose(document.querySelector("select"), "Editor");
  expect(options()).toEqual([]);
  const button = (name: string) =>
    [...document.querySelectorAll("button")].find((el) => el.textContent === name);
  await click(button("Load more"));
  expect(next).toHaveBeenCalledOnce();
  await click(button("Clear filters"));
  expect(options()).toHaveLength(3);
});

it("keeps server-filtered results intact and delegates filter changes to the caller", async () => {
  const filters = {
    role: "",
    search: "remote match",
    roles: ["Viewer"],
    setSearch: vi.fn(),
    setRole: vi.fn(),
  };
  await mount(<PeopleList {...base} pages={[{ result: profiles.slice(1) }]} filters={filters} />);
  expect(options()).toHaveLength(2);
  await typeInto(search(), "new");
  expect(filters.setSearch).toHaveBeenCalledWith("new");
  await choose(document.querySelector("select"), "Viewer");
  expect(filters.setRole).toHaveBeenCalledWith("Viewer");
});
