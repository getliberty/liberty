/** Free text shown at most `max` characters long, with an ellipsis where it was cut. */
export function clip(text: string, max: number) {
  return text.length > max ? `${text.slice(0, max)}…` : text;
}
