// The server password on the page: the field, the dialog Play leads to, the lock in the list. The rule lives in Rust
// (password.rs); the field checks the same one so the player sees why before sending (launcher-prototype.html, Password).
import type * as api from "./api";
import { closeDialog, openDialog } from "./dialog";
import { $, esc } from "./dom";

const MAX_BYTES = 64;

/** The lock before a server's name; `sr` words it for a screen reader. */
export const LOCK = `<span class="lock" data-tip="Needs a password"><svg viewBox="0 0 11 12" aria-hidden="true"><rect x="1" y="5" width="9" height="7" fill="currentColor"/><path d="M3 5V3.6a2.5 2.5 0 0 1 5 0V5" fill="none" stroke="currentColor" stroke-width="1.5"/></svg></span><span class="sr">Needs a password: </span>`;

/** Why a server couldn't take `v`, or "" when it could. */
function problem(v: string): string {
  if (!v.length) return "Enter the password.";
  if (/\p{Cc}/u.test(v)) return "Remove control characters.";
  if (new TextEncoder().encode(v).length > MAX_BYTES)
    return `Too long. A server password can use up to ${MAX_BYTES} bytes.`;
  return "";
}

export function pwField(id: string, remember = false): string {
  return `<div class="pwbox"><label for="${id}">Server password</label>
    <div class="pwrow"><input class="input" id="${id}" type="password" autocomplete="off" spellcheck="false" aria-describedby="${id}-e"><button type="button" class="btn ghost" id="${id}-show" aria-pressed="false">Show</button></div>
    <ul class="errs" id="${id}-e" aria-live="polite"></ul>
    <label class="check"><input type="checkbox" id="${id}-keep" ${remember ? "checked" : ""}> Remember on this computer</label></div>`;
}

/** Show/Hide, Enter submits, typing clears the error. `value` puts back what was typed before a re-render. */
export function bindPw(id: string, submit: () => void, value?: string): void {
  const input = $<HTMLInputElement>("#" + id);
  const show = $<HTMLButtonElement>("#" + id + "-show");
  if (value !== undefined) input.value = value;
  show.onclick = () => {
    const on = input.type === "password";
    input.type = on ? "text" : "password";
    show.textContent = on ? "Hide" : "Show";
    show.setAttribute("aria-pressed", String(on));
    input.focus();
  };
  input.oninput = () => {
    input.setAttribute("aria-invalid", "false");
    $("#" + id + "-e").innerHTML = "";
  };
  input.onkeydown = (e) => {
    if (e.key === "Enter") submit();
  };
}

/** The typed password and the Remember box, or null after showing why the server couldn't take it. */
export function pwValue(id: string): { password: string; remember: boolean } | null {
  const input = $<HTMLInputElement>("#" + id);
  const why = problem(input.value);
  input.setAttribute("aria-invalid", why ? "true" : "false");
  $("#" + id + "-e").innerHTML = why ? `<li>${esc(why)}</li>` : "";
  if (why) {
    input.focus();
    return null;
  }
  return { password: input.value, remember: $<HTMLInputElement>("#" + id + "-keep").checked };
}

const TECH = `<details class="tech"><summary>Technical details</summary><div class="tbody">
  <span>The password doesn't cross the network: the server gets a proof made from it for this connection attempt only.</span>
  <span>A remembered password is encrypted for your Windows account and kept for this server's identity key.</span></div></details>`;

/** Play on a server that needs a password none is remembered for; `join` starts the session with it. */
export function passwordDialog(
  server: api.Server,
  name: string | null,
  join: (pw: { password: string; remember: boolean }) => void,
): void {
  // The list's name first: the one the player clicked; the server's own as it reported, for a typed address.
  const title = server.name ?? name ?? `${server.host}:${server.port}`;
  openDialog(
    `<h3 id="dlgTitle">${esc(title)} needs a password</h3>
    <div class="sub">Ask the server owner for it</div>
    ${pwField("pw")}
    ${TECH}
    <div class="row-end"><button type="button" class="btn flat" id="pwCancel">Cancel</button><button type="button" class="btn primary" id="pwOk">Join</button></div>`,
    { onEscape: closeDialog },
  );
  const ok = () => {
    const pw = pwValue("pw");
    if (!pw) return;
    closeDialog();
    join(pw);
  };
  bindPw("pw", ok);
  $("#pwCancel").onclick = closeDialog;
  $("#pwOk").onclick = ok;
  $("#pw").focus();
}
