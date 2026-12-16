import { useNavigate } from "@tanstack/react-router";
import { useId, useMemo, useState } from "react";
import { useChrome } from "@/app/shell/chrome";
import { useTheme } from "@/app/theme/context";
import {
  Command,
  CommandEmpty,
  CommandFooter,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/ui/command";
import { Kbd } from "@/ui/kbd";
import { type EntryKind, type PaletteEntry, paletteEntries, type SectionFilter } from "./entries";
import { rank } from "./fuzzy";
import { usePaletteSources } from "./use-sources";

const kinds = {
  page: "Page",
  section: "Section",
  project: "Project",
  dataset: "Dataset",
  organization: "Organization",
  action: "Action",
} satisfies Record<EntryKind, string>;

/** The search, the ranked entries and the keys: loaded when the palette first opens. */
export default function PaletteContent(props: { close: () => void; include?: SectionFilter }) {
  const navigate = useNavigate();
  const { preference, theme, choose: chooseTheme } = useTheme();
  const { signOut } = useChrome();
  const { sources, failed, loading } = usePaletteSources(props.include);
  const [query, setQuery] = useState("");
  const keysId = useId();
  const { include } = props;
  const entries = useMemo(
    () =>
      paletteEntries(
        { ...sources, theme: { preference, theme } },
        { chooseTheme, signOut },
        include,
      ),
    [sources, preference, theme, chooseTheme, signOut, include],
  );
  const ranked = useMemo(() => rank(entries, query), [entries, query]);

  function choose(entry: PaletteEntry) {
    props.close();
    if (entry.target.kind === "navigate") return navigate(entry.target.to);
    entry.target.run();
  }

  return (
    <Command
      items={ranked}
      query={query}
      onQueryChange={setQuery}
      itemToString={(entry) => entry.label}
    >
      <CommandInput
        label="Go to or run"
        placeholder="Go to a project, dataset or section…"
        describedBy={keysId}
      />
      <CommandEmpty>No place or action matches “{query.trim()}”.</CommandEmpty>
      <CommandList<PaletteEntry>>
        {(entry) => (
          <CommandItem key={entry.key} value={entry} onClick={() => choose(entry)}>
            <entry.icon aria-hidden />
            <span className="truncate">{entry.label}</span>
            {entry.detail && (
              <span className="truncate text-[0.8125rem] text-muted-foreground">
                {entry.detail}
              </span>
            )}
            <span className="ml-auto shrink-0 pl-2 text-2xs text-muted-foreground">
              {kinds[entry.kind]}
            </span>
          </CommandItem>
        )}
      </CommandList>
      <CommandFooter id={keysId}>
        <span className="inline-flex items-center gap-1.5">
          <Kbd>↑</Kbd>
          <Kbd>↓</Kbd>
          to move
        </span>
        <span className="inline-flex items-center gap-1.5">
          <Kbd>Enter</Kbd>
          to open
        </span>
        <span className="inline-flex items-center gap-1.5">
          <Kbd>Esc</Kbd>
          to close
        </span>
        {failed.length > 0 ? (
          <span role="alert" className="ml-auto text-destructive">
            Could not load {failed.join(" and ")}.
          </span>
        ) : (
          loading && (
            <span role="status" className="ml-auto">
              Loading…
            </span>
          )
        )}
      </CommandFooter>
    </Command>
  );
}
