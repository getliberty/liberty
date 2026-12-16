/** The key that opens the command palette with ⌘ on Apple keyboards and Ctrl elsewhere. */
type KeyPress = Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">;

/** ⌘K or Ctrl+K, with no other modifier: both work on every platform. */
export function isPaletteShortcut(event: KeyPress) {
  return (
    event.key.toLowerCase() === "k" &&
    (event.metaKey || event.ctrlKey) &&
    !event.altKey &&
    !event.shiftKey
  );
}

/** For `aria-keyshortcuts`: the shortcut as assistive tech names keys. */
export const paletteKeyShortcuts = "Meta+K Control+K";

/** The shortcut as this platform's keyboard prints it: ⌘K on Apple devices, Ctrl K elsewhere. */
export function shortcutLabel(platform: string, key = "K") {
  return /mac|iphone|ipad|ipod/i.test(platform) ? `⌘${key}` : `Ctrl ${key}`;
}
