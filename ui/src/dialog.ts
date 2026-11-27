// Modal dialogs: role=dialog/alertdialog, aria-modal, labelled by #dlgTitle, Escape, focus trap and focus return.
import { $, $$ } from "./dom";

interface Open {
  returnTo: Element | null;
  onEscape: (() => void) | null;
}

let open: Open | null = null;
const closedHandlers: (() => void)[] = [];

/** Runs `handler` after every dialog closes, for what waits until no dialog is open. */
export function onDialogClosed(handler: () => void): void {
  closedHandlers.push(handler);
}

export interface DialogOptions {
  alert?: boolean;
  /** Escape does nothing when this is null: some steps must not be cancelled by a stray key. */
  onEscape?: (() => void) | null;
}

export function openDialog(html: string, { alert = false, onEscape = null }: DialogOptions = {}): HTMLElement {
  const ov = $("#ov");
  // A dialog replacing another returns focus to where the first one was opened from.
  const returnTo = open ? open.returnTo : document.activeElement;
  ov.innerHTML = `<div class="card ${alert ? "alert" : ""}" role="${alert ? "alertdialog" : "dialog"}" aria-modal="true" aria-labelledby="dlgTitle">${html}</div>`;
  ov.hidden = false;
  open = { returnTo, onEscape };
  const card = $(".card", ov);
  (card.querySelector<HTMLElement>("[data-autofocus]") ?? focusables(ov)[0])?.focus();
  return card;
}

export function closeDialog(): void {
  const ov = $("#ov");
  ov.hidden = true;
  ov.innerHTML = "";
  const back = open?.returnTo;
  open = null;
  if (back instanceof HTMLElement && document.contains(back) && back.offsetParent) back.focus();
  for (const h of closedHandlers) h();
}

export const dialogOpen = (): boolean => open !== null;

export function setEscape(onEscape: (() => void) | null): void {
  if (open) open.onEscape = onEscape;
}

function focusables(root: ParentNode): HTMLElement[] {
  return $$('button:not([disabled]), input:not([disabled]), summary, [tabindex="0"], a[href]', root).filter(
    (e) => e.offsetParent !== null,
  );
}

document.addEventListener("keydown", (e) => {
  if (!open) return;
  if (e.key === "Escape") {
    e.preventDefault();
    open.onEscape?.();
    return;
  }
  if (e.key !== "Tab") return;
  const f = focusables($("#ov"));
  if (!f.length) return;
  const i = f.indexOf(document.activeElement as HTMLElement);
  if (e.shiftKey && i <= 0) {
    e.preventDefault();
    f[f.length - 1].focus();
  } else if (!e.shiftKey && i === f.length - 1) {
    e.preventDefault();
    f[0].focus();
  }
});
