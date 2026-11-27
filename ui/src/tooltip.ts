// The launcher's tooltip: one element for the whole window, for every element with `data-tip`. It shows after a short
// hover, at once on keyboard focus or when moving from one tip to the next; `data-tip-clip` shows it only while the
// element's own text is cut off. A focusable element gets the text as its description; any other carries it as `.sr`
// text already (see `tip` in dom.ts), since a screen reader never hovers it.

const SHOW_MS = 450;
const WARM_MS = 400;
const GAP = 6;
const EDGE = 8;

let box: HTMLElement;
let target: HTMLElement | null = null;
let timer = 0;
let hiddenAt = 0;
let pointer = { x: -1, y: -1 };

const tipOf = (node: EventTarget | null): HTMLElement | null =>
  node instanceof Element ? node.closest<HTMLElement>("[data-tip]") : null;

const focusable = (el: HTMLElement) => el.matches("button, a[href], input, summary, [tabindex]");

function describe(el: HTMLElement, on: boolean): void {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(" ").filter((id) => id && id !== box.id);
  if (on) ids.push(box.id);
  if (ids.length) el.setAttribute("aria-describedby", ids.join(" "));
  else el.removeAttribute("aria-describedby");
}

function place(el: HTMLElement): void {
  const r = el.getBoundingClientRect();
  const b = box.getBoundingClientRect();
  let top = r.bottom + GAP;
  if (top + b.height > innerHeight - EDGE) top = r.top - GAP - b.height;
  const left = Math.max(EDGE, Math.min(r.left + r.width / 2 - b.width / 2, innerWidth - EDGE - b.width));
  box.style.left = `${Math.round(left)}px`;
  box.style.top = `${Math.round(Math.max(EDGE, top))}px`;
}

function show(el: HTMLElement): void {
  const text = el.dataset.tip;
  if (!text || (el.hasAttribute("data-tip-clip") && el.scrollWidth <= el.clientWidth)) return hide();
  if (target && target !== el) describe(target, false);
  target = el;
  box.textContent = text;
  box.hidden = false;
  // A label that already says it needs no description repeating it.
  const said = (el.getAttribute("aria-label") ?? el.textContent ?? "").toLowerCase();
  if (focusable(el) && !said.includes(text.toLowerCase())) describe(el, true);
  place(el);
}

function hide(): void {
  clearTimeout(timer);
  if (!target) return;
  describe(target, false);
  target = null;
  box.hidden = true;
  hiddenAt = Date.now();
}

function schedule(el: HTMLElement | null, delay: number): void {
  clearTimeout(timer);
  if (!el) return hide();
  timer = window.setTimeout(() => show(el), !box.hidden || Date.now() - hiddenAt < WARM_MS ? 0 : delay);
}

export function bindTooltips(): void {
  box = document.createElement("div");
  box.id = "tip";
  box.className = "tip";
  box.setAttribute("role", "tooltip");
  box.hidden = true;
  document.body.append(box);

  document.addEventListener("pointerover", (e) => {
    const el = tipOf(e.target);
    if (el !== target) schedule(el, SHOW_MS);
  });
  document.addEventListener("pointerout", (e) => {
    if (!e.relatedTarget) hide();
  });
  document.addEventListener("pointermove", (e) => {
    pointer = { x: e.clientX, y: e.clientY };
  });
  document.addEventListener("pointerdown", hide);
  document.addEventListener("focusin", (e) => {
    const el = tipOf(e.target);
    if (el && e.target instanceof HTMLElement && e.target.matches(":focus-visible")) schedule(el, 0);
    else hide();
  });
  document.addEventListener("focusout", (e) => {
    if (target && tipOf(e.target) === target && !target.matches(":hover")) hide();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") hide();
  });
  document.addEventListener("scroll", hide, true);
  window.addEventListener("blur", hide);
  window.addEventListener("resize", hide);
  // The panels render anew while the pointer rests on them (fresh player counts): follow to the new element.
  new MutationObserver(() => {
    if (!target || target.isConnected) return;
    const text = target.dataset.tip;
    const again = tipOf(document.elementFromPoint(pointer.x, pointer.y));
    if (again && again.dataset.tip === text) show(again);
    else hide();
  }).observe(document.body, { childList: true, subtree: true });
}
