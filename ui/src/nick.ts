// The one nickname field: setup, Settings and the retry after a rejected nickname. The rule lives in Rust (nick.rs).
import { checkNick, type NickCheck, type NickError } from "./api";
import { $, esc } from "./dom";

const MESSAGES: Record<NickError, string> = {
  empty: "Enter a nickname.",
  invisible: "Remove control or invisible formatting characters.",
  edge_space: "Remove spaces at the start or end.",
  spacing: "Use one ordinary space between words.",
  too_short: "Too short. A nickname needs at least 3 characters.",
  too_long: "Too long. A nickname can have up to 32 characters.",
  too_many_bytes: "Too long. Some of these characters take 3 or 4 bytes, and a nickname can use up to 64 bytes.",
};

export function nickField(id: string, value: string, label: string): string {
  return `<div class="nickbox">
    <label class="sr" for="${id}">${esc(label)}</label>
    <div class="nickrow"><input class="input big-nick" id="${id}" value="${esc(value)}" spellcheck="false" autocomplete="off" aria-describedby="${id}-c ${id}-e"><span class="count" id="${id}-c"></span></div>
    <ul class="errs" id="${id}-e" aria-live="polite"></ul></div>`;
}

/** Re-checks on every keystroke; an answer for older text is dropped, so a slow reply never overwrites a newer one. */
export function bindNick(id: string, onChange: (ok: boolean, value: string) => void): void {
  const input = $<HTMLInputElement>("#" + id);
  let seq = 0;
  const update = async () => {
    const mine = ++seq;
    const value = input.value;
    const r: NickCheck = await checkNick(value);
    if (mine !== seq || !input.isConnected) return;
    const count = $("#" + id + "-c");
    count.textContent = `${r.chars} / ${r.max}`;
    count.setAttribute("aria-label", `${r.chars} of ${r.max} characters`);
    count.classList.toggle("over", r.errors.includes("too_long") || r.errors.includes("too_many_bytes"));
    input.setAttribute("aria-invalid", r.errors.length ? "true" : "false");
    $("#" + id + "-e").innerHTML = r.errors.map((e) => `<li>${MESSAGES[e]}</li>`).join("");
    onChange(r.errors.length === 0, value);
  };
  input.addEventListener("input", update);
  void update();
}
