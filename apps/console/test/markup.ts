/**
 * Static markup without presentation: class lists and icons go, so assertions read the
 * structure, text and states a person and assistive tech meet.
 */
export function bare(markup: string) {
  return markup.replace(/ class="[^"]*"/g, "").replace(/<svg\b[^>]*>.*?<\/svg>/g, "");
}
