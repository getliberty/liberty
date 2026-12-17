import { memo, useId, useRef } from "react";
import "./code.css";

type Language = "groq" | "json" | "sql";

// Lexical colour only. Keep the source intact, including unfinished strings while typing.
// Alternatives consume disjoint runs, and never search backwards for closing quotes.
const token =
  /\/\/[^\n]*|"[^"\\]*(?:\\[\s\S][^"\\]*)*"?|'[^'\\]*(?:\\[\s\S][^'\\]*)*'?|\$\w+|\w+(?:::\w+)*|[|*^@=!<>+&%-]+/g;
const keywords = /^(?:true|false|null|asc|desc|in|match)$/i;
const sqlWords =
  /^(?:select|from|where|with|distinct|as|and|or|not|is|order|by|group|having|limit|offset|any|join|on|left|inner|union|all|case|when|then|else|end|nulls|first|last)$/i;

function colour(word: string, language: Language, next: string | undefined) {
  if (word.startsWith("//")) return "comment";
  if (word.startsWith("$")) return "param";
  if (/^['"]/.test(word)) return next === ":" ? "key" : "string";
  if (/^\d/.test(word)) return "number";
  if (keywords.test(word) || (language === "sql" && sqlWords.test(word))) return "keyword";
  if (next === "(" || !/^\w/.test(word)) return "call";
  return undefined;
}

export const previewLimit = 65_536;

/** Bound both work and React node count. Large documents still render and copy as plain text. */
export const Highlight = memo(function Highlight({
  source,
  language,
}: {
  source: string;
  language: Language;
}) {
  if (source.length > previewLimit) return source;
  const parts = [];
  let cursor = 0;
  for (const match of source.matchAll(token)) {
    const end = match.index + match[0].length;
    const tone = colour(match[0], language, source[end]);
    if (!tone) continue;
    if (parts.length >= 4000) break;
    parts.push(
      source.slice(cursor, match.index),
      <span key={match.index} data-token={tone}>
        {match[0]}
      </span>,
    );
    cursor = end;
  }
  return (
    <>
      {parts}
      {source.slice(cursor)}
    </>
  );
});

export function Editor({
  language,
  value,
  onChange,
}: {
  language: "groq" | "json";
  value: string;
  onChange: (value: string) => void;
}) {
  const id = useId();
  const layer = useRef<HTMLDivElement>(null);
  const params = language === "json";
  const lines = value.length <= previewLimit ? value.split("\n").length : 0;
  return (
    <div className="source-editor" data-language={language}>
      <label htmlFor={id} className="sr-only">
        {params ? "Parameters (JSON object)" : "GROQ query"}
      </label>
      <div aria-hidden className="source-layer" ref={layer}>
        <div className="source-lines">
          {lines <= 2000 && Array.from({ length: lines }, (_, i) => i + 1).join("\n")}
        </div>
        <pre>
          <Highlight source={value} language={language} />
        </pre>
      </div>
      <textarea
        id={id}
        wrap="off"
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={false}
        placeholder={params ? '{"type": "post"}' : "Enter a GROQ query"}
        value={value}
        onScroll={({ currentTarget }) => {
          if (layer.current) {
            layer.current.style.transform = `translateY(${-currentTarget.scrollTop}px)`;
            layer.current.style.setProperty("--scroll-x", `${-currentTarget.scrollLeft}px`);
          }
        }}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
    </div>
  );
}
