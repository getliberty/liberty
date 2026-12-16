/**
 * Fuzzy matching for the command palette: the query's characters must appear in order, and a
 * match scores higher when it starts a word, runs on from the previous match or starts the text.
 * Both sides are lowercased by the caller once, not per keystroke.
 */

const consecutive = 5;
const wordStart = 6;
const textStart = 4;
/** Opening a gap costs more than widening it, so one run beats scattered initials. */
const gapOpen = 3;
const gapExtend = 1;

function boundary(text: string, index: number) {
  if (index === 0) return true;
  const before = text.charCodeAt(index - 1);
  // Not a letter or digit: a space, dash, slash, dot or underscore starts a new word.
  return !((before >= 97 && before <= 122) || (before >= 48 && before <= 57) || before > 127);
}

/**
 * How well `needle` matches `haystack`, or `undefined` when it is not a subsequence.
 *
 * A forward scan finds where the earliest full match ends; a backward scan from there finds the
 * shortest window that still holds the needle, so "mem" in "my members" scores "mem" in
 * "members", not the scattered letters. The score walks that window once.
 * O(n) time in the haystack's length, O(1) extra space.
 */
export function fuzzyScore(needle: string, haystack: string): number | undefined {
  if (needle.length === 0) return 0;
  let at = 0;
  let end = -1;
  for (let index = 0; index < haystack.length; index++) {
    if (haystack[index] === needle[at] && ++at === needle.length) {
      end = index;
      break;
    }
  }
  if (end < 0) return undefined;
  let start = end;
  for (let back = needle.length - 1; start >= 0; start--) {
    if (haystack[start] === needle[back] && --back < 0) break;
  }
  let score = start === 0 ? textStart : 0;
  let previous = start - 1;
  at = 0;
  for (let index = start; index <= end && at < needle.length; index++) {
    if (haystack[index] !== needle[at]) {
      score -= previous === index - 1 ? gapOpen : gapExtend;
      continue;
    }
    score += 1;
    if (previous === index - 1 && index > start) score += consecutive;
    if (boundary(haystack, index)) score += wordStart;
    previous = index;
    at++;
  }
  return score;
}

/** Something to rank: its label first, then other words it answers to, all lowercased. */
export type Searchable = { readonly search: readonly string[] };

/**
 * The items that match `query`, best first; ties keep their given order. With an empty query
 * every item comes back unchanged. A match on the label counts more than one on another word.
 * O(total search text) per call, plus sorting the matches.
 */
export function rank<T extends Searchable>(items: readonly T[], query: string): readonly T[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return items;
  const scored: { item: T; score: number; order: number }[] = [];
  items.forEach((item, order) => {
    let best: number | undefined;
    item.search.forEach((text, field) => {
      const score = fuzzyScore(needle, text);
      if (score === undefined) return;
      const weighted = field === 0 ? score : score - 2;
      if (best === undefined || weighted > best) best = weighted;
    });
    if (best !== undefined) scored.push({ item, score: best, order });
  });
  scored.sort((a, b) => b.score - a.score || a.order - b.order);
  return scored.map(({ item }) => item);
}

export const words = (...parts: (string | undefined)[]) =>
  parts.filter((part): part is string => !!part).map((part) => part.toLowerCase());
