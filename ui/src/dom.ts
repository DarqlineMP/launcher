/** The element `sel` must exist in the static page or in what was just rendered; a miss is a bug. */
export function $<T extends HTMLElement = HTMLElement>(sel: string, root: ParentNode = document): T {
  const el = root.querySelector<T>(sel);
  if (!el) throw new Error(`missing element ${sel}`);
  return el;
}

export function $opt<T extends HTMLElement = HTMLElement>(sel: string, root: ParentNode = document): T | null {
  return root.querySelector<T>(sel);
}

export function $$<T extends HTMLElement = HTMLElement>(sel: string, root: ParentNode = document): T[] {
  return [...root.querySelectorAll<T>(sel)];
}

/** Every value that reaches innerHTML goes through this: names and texts come from servers and links. */
export function esc(value: unknown): string {
  return String(value).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

/** `text` on the page, `more` only in its tooltip and for screen readers. Both must already be escaped. */
export function tip(text: string, more: string): string {
  return `<span data-tip="${text}${more}">${text}<span class="sr">${more}</span></span>`;
}

/** Widths of bars and progress set through CSSOM, which the CSP allows (inline style attributes it does not). */
export function applyWidths(root: ParentNode): void {
  for (const el of $$("[data-pct]", root)) el.style.width = `${Number(el.dataset.pct) || 0}%`;
}
