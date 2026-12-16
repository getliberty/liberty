/**
 * Joins class names, skipping falsy parts. Variants are designed not to overlap, so the
 * console needs no class-conflict resolver.
 */
export function cn(...parts: (string | false | null | undefined)[]) {
  return parts.filter(Boolean).join(" ");
}
