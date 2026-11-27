// A session that ended abnormally, shown once as the client recorded it. A report goes only with the player's approval,
// or without asking once they chose that, and never with the memory dump unasked (docs/crash-reports.md §Sending).
import * as api from "./api";
import { closeDialog, dialogOpen, onDialogClosed, openDialog } from "./dialog";
import { $, esc } from "./dom";
import { S } from "./state";

/** A check that came while something else was on screen; it runs when that goes away. */
let waiting = false;
/** Taken from Rust (which deleted its markers) but not shown yet: kept until the screen is free. */
let pending: api.CrashView | null = null;

const busy = () => S.screen === "wizard" || S.joining || dialogOpen();

const fmtWhen = (unix: number) =>
  new Date(unix * 1000).toLocaleString("en-US", {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });

function fmtSize(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function fmtLength(s: number): string {
  if (s < 60) return `${s} ${s === 1 ? "second" : "seconds"}`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} ${m === 1 ? "minute" : "minutes"}`;
  return `${Math.floor(m / 60)} h ${m % 60} min`;
}

/** Asks Rust for a session that ended abnormally and shows it; waits while setup, joining or a dialog is on screen. */
export async function checkCrash(): Promise<void> {
  if (busy()) {
    waiting = true;
    return;
  }
  waiting = false;
  // A newer crash replaces one not shown yet; the older one stays in Settings → Reports.
  pending = (await api.takeCrash()) ?? pending;
  showPending();
}

function showPending(): void {
  if (!pending || busy()) return;
  const c = pending;
  pending = null;
  crashDialog(c);
}

onDialogClosed(() => {
  if (waiting) void checkCrash();
  else showPending();
});

function crashDialog(c: api.CrashView): void {
  const report = c.report !== null;
  const out = c.outgoing;
  const title = c.kind === "hang" ? "The game stopped responding" : "The game closed unexpectedly";
  const sub = [
    c.live ? "" : "Last session · ",
    fmtWhen(c.time),
    c.sessionSeconds !== null ? ` · after ${fmtLength(c.sessionSeconds)}` : "",
    c.server ? ` on ${esc(c.server)}` : "",
  ].join("");
  const saved = `DarqlineMP saved a crash report on this computer.${out?.auto ? "" : " Nothing was sent."}`;
  const reason =
    c.kind === "crash"
      ? `<b>${saved}</b>`
      : c.kind === "hang"
        ? `<b>The game froze for more than 15 seconds and was closed.</b><span>${saved}</span>`
        : `<b>DarqlineMP couldn't record what happened.</b><span>This happens when the game is ended from outside, for example from Task Manager, or the computer loses power.${c.logSaved ? " The session log was saved on this computer." : ""}</span>`;
  // Only what the client managed to write: `report.json` names a missing dump or log as null.
  const parts = [
    c.dumpSaved ? (c.kind === "hang" ? "memory dump of every thread" : "memory dump") : "",
    c.logSaved ? "end of the log" : "",
  ];
  const contents = parts.filter(Boolean).join(", ") || "no memory dump or log (they couldn't be written)";
  const at = c.module ? `${esc(c.module)}+${esc(c.offset ?? "")}` : `${esc(c.offset ?? "")} (outside any module)`;
  const tech = report
    ? `<span>${c.kind === "hang" ? "Game thread at" : `Exception ${esc(c.exception ?? "")} at`} ${at}</span>
       <span>Client ${esc(c.client)} · protocol ${esc(c.protocol ?? "unknown")} · Windows ${esc(c.windows ?? "unknown")}</span>
       <span>Report: %LOCALAPPDATA%\\DarqlineMP\\Crashes\\${esc(c.report)}</span>
       <span>Contains: ${contents}</span>`
    : `<span>Client ${esc(c.client)}</span><span>Log: %LOCALAPPDATA%\\DarqlineMP\\Logs\\${esc(c.log)}</span>`;
  const earlier = c.earlier
    ? ` ${c.earlier} earlier ${c.earlier === 1 ? "session" : "sessions"} also ended unexpectedly; Settings → Reports opens their reports and logs.`
    : "";
  const manual = report
    ? "To report it, attach report.json and client.log from the report folder. Don't post crash.dmp: it may hold data from your game session. Share it only if a DarqlineMP developer asks."
    : "To report it, attach the log from the log folder.";
  const folder = report ? "Open report folder" : "Open log folder";
  const buttons = !out
    ? `<button type="button" class="btn flat" id="crNo">Not now</button><button type="button" class="btn primary" id="crOpen" data-autofocus>${folder}</button>`
    : out.auto
      ? `<button type="button" class="btn flat" id="crOpen">${folder}</button><span class="grow"></span><button type="button" class="btn primary" id="crNo" data-autofocus>Close</button>`
      : `<button type="button" class="btn flat" id="crOpen">${folder}</button><span class="grow"></span><button type="button" class="btn flat" id="crNo">Not now</button><button type="button" class="btn primary" id="crSend" data-autofocus>Send report</button>`;
  openDialog(
    `<h3 id="dlgTitle">${title}</h3>
    <div class="sub">${sub}</div>
    <div class="reason warn">${reason}</div>
    ${out ? sendSection(out) : ""}
    ${out && !earlier ? "" : `<p class="foot-hint m0">${(out ? "" : manual + " ") + earlier.trim()}</p>`}
    <details class="tech"><summary>Technical details</summary><div class="tbody">${tech}</div></details>
    <p class="addr-err m0" id="crErr" role="alert"></p>
    <div class="row-end">${buttons}</div>`,
    { onEscape: closeDialog },
  );
  $("#crNo").onclick = closeDialog;
  $("#crOpen").onclick = async () => {
    try {
      await (report ? api.openFolder("crashes", c.report) : api.openFolder("logs"));
      // With a report to send the dialog stays: opening the folder isn't a choice about sending.
      if (!out) closeDialog();
    } catch (e) {
      $("#crErr").textContent = `✕ Couldn't open the folder: ${String(e)}.`;
    }
  };
  if (!out) return;
  if (out.auto) {
    void send(out, false, false);
    return;
  }
  $("#crSend").onclick = () => {
    const dump = document.querySelector<HTMLInputElement>("#crDump")?.checked ?? false;
    void send(out, dump, $<HTMLInputElement>("#crAlways").checked);
  };
}

/** What will be sent, the dump and the "without asking" choice; with `auto`, the sending status instead of the choices. */
function sendSection(out: api.OutgoingReport): string {
  const text = out.log === null ? out.report : `${out.report}\n\nlog:\n${out.log}`;
  const size = fmtSize(new TextEncoder().encode(text).length);
  const review = `<details class="tech"><summary>What ${out.auto ? "is" : "will be"} sent (${size} of text)</summary><pre class="sendtext">${esc(text)}</pre></details>`;
  if (out.auto) {
    return `<div class="sendbox"><p class="m0" id="crStatus" role="status">Sending the report, without the memory dump…</p>${review}
      <p class="foot-hint m0">You chose to send reports automatically; Settings → Reports turns it off.</p></div>`;
  }
  const d = out.dump;
  const dump = d
    ? `<label class="check"><input type="checkbox" id="crDump" ${d.tooLarge ? "disabled" : ""}><span>Include the memory dump (${esc(d.name)}, ${fmtSize(d.size)})<small>${d.tooLarge ? "It's too large to send." : "It can't be reviewed and may hold data from the game's memory, such as your nickname, chat or a server address."}</small></span></label>`
    : "";
  return `<div class="sendbox" id="crSendBox"><p class="m0">Send this report to DarqlineMP to help fix the problem? Your nickname, server addresses and IP addresses are removed from the log; below is everything that is sent.</p>${review}${dump}
    <label class="check"><input type="checkbox" id="crAlways"><span>Send reports automatically from now on<small>Without the memory dump.</small></span></label>
    <p class="foot-hint m0">You can withdraw consent in Settings → Reports; it doesn't affect reports already sent. To have those deleted, write to contact@darqline.com with your installation ID.</p></div>`;
}

async function send(out: api.OutgoingReport, dump: boolean, always: boolean): Promise<void> {
  const btn = document.querySelector<HTMLButtonElement>("#crSend");
  const status = document.querySelector<HTMLElement>("#crStatus");
  if (btn) btn.disabled = true;
  $("#crErr").textContent = "";
  try {
    await api.sendCrashReport(out.token, dump, always);
    S.st = await api.launcherState();
    const done = `✓ The report was sent${dump ? " with the memory dump" : ""}. Thank you.`;
    if (status) status.textContent = done;
    const box = document.querySelector<HTMLElement>("#crSendBox");
    if (box) box.innerHTML = `<p class="m0" role="status">${done}</p>`;
    btn?.remove();
    const close = $("#crNo");
    close.textContent = "Close";
    close.focus();
  } catch (e) {
    if (status) status.textContent = "The report wasn't sent; it stays on this computer.";
    $("#crErr").textContent = `✕ ${String(e)}.`;
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Try again";
    } else if (out.auto && !document.querySelector("#crRetry")) {
      const retry = document.createElement("button");
      retry.type = "button";
      retry.id = "crRetry";
      retry.className = "btn flat";
      retry.textContent = "Try again";
      retry.onclick = () => {
        retry.remove();
        void send(out, false, false);
      };
      $("#crNo").before(retry);
    }
  }
}
