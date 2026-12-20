// The session as Rust reports it: the joining dialog with its stages, refusals and failures, and the bar on top.
import * as api from "./api";
import { closeDialog, dialogOpen, openDialog, setEscape } from "./dialog";
import { $, $opt, applyWidths, esc } from "./dom";
import { showOutcome, type Source } from "./identity";
import { bindNick, nickField } from "./nick";
import { bindPw, passwordDialog, pwField, pwValue } from "./password";
import { render, S, serverLabel } from "./state";

const STAGES = [
  "Checking DarqlineMP files",
  "Checking the game installation",
  "Starting the game",
  "Starting DarqlineMP",
  "Waiting for the game",
  "Connecting to",
  "Signing in to",
];
/** From this stage on SA DE is running. */
const STARTED = 2;
/** The handshake, and the server's login after it: both name the server. */
const CONNECTING = 5;
const SIGNING_IN = 6;

/** Where a join that waits for its turn stands, for the connecting stage; empty when it does not wait. */
function queueText(v: api.SessionView): string {
  if (v.queueAhead === null || v.stage !== CONNECTING) return "";
  return v.queueAhead === 0
    ? " (the server is busy: you are next)"
    : ` (the server is busy: ${v.queueAhead} ${v.queueAhead === 1 ? "player" : "players"} ahead of you)`;
}

/** The stages to list: signing in only once a server's login holds the player, a server without one never asks. */
function stagesShown(v: api.SessionView): string[] {
  return v.stage >= SIGNING_IN ? STAGES : STAGES.slice(0, SIGNING_IN);
}

let detOpen = false;
let flashUntil = 0;
let tick: number | undefined;
/** When the server checks a password again after `password_attempts`; 0 outside that refusal. */
let passwordWaitUntil = 0;
let passwordTick: number | undefined;

/** Play: the server's identity first, then the session; a server that isn't joined says why in a dialog. */
export function startJoin(
  server: api.Server,
  source: Source = "list",
  pw?: { password: string; remember: boolean },
): void {
  S.joining = true;
  detOpen = false;
  // A move's dialogs go on with that move, which joins nothing once the game left the server that offered it.
  (source === "move" ? api.playMove(server, pw) : api.play(server, pw))
    .then((outcome) => {
      if (outcome.kind === "started") return;
      S.joining = false;
      if (outcome.kind === "password")
        return passwordDialog(server, outcome.name, (typed) => startJoin(server, source, typed));
      showOutcome(server, outcome, source);
    })
    .catch((e) => problemOnly(String(e)));
}

/** A move the player agreed to in the game that needs them here: the same dialogs as a Play of that server. */
export function onRedirect(v: api.RedirectView): void {
  if (v.problem !== null) return problemOnly(v.problem);
  if (!v.outcome) return;
  const outcome = v.outcome;
  if (outcome.kind === "password")
    return passwordDialog(v.server, outcome.name, (typed) => startJoin(v.server, "move", typed));
  showOutcome(v.server, outcome, "move");
}

function problemOnly(text: string): void {
  S.joining = false;
  openDialog(
    `<h3 id="dlgTitle">Couldn't join</h3><div class="reason" role="alert"><span>${esc(text)}</span></div>
    <div class="row-end"><button type="button" class="btn primary" id="pOk" data-autofocus>OK</button></div>`,
    { alert: true, onEscape: closeDialog },
  );
  $("#pOk").onclick = closeDialog;
}

/** Called on every `session` event. */
export function onSession(v: api.SessionView): void {
  const before = S.session;
  S.session = v;
  if (v.reject?.reason !== "password_attempts") passwordWaitUntil = 0;
  else if (before?.reject?.reason !== "password_attempts") passwordWaitUntil = Date.now() + v.reject.banSeconds * 1000;
  if (v.phase === "playing" && before?.phase !== "playing") flashUntil = Date.now() + 4000;
  if (["launching", "connecting", "rejected", "failed"].includes(v.phase) && before && before.phase !== v.phase)
    S.joining = true;
  if (["playing", "open", "idle"].includes(v.phase)) {
    if (S.joining && dialogOpen()) closeDialog();
    S.joining = false;
  }
  render();
}

export function renderSession(): void {
  renderBar();
  if (S.joining) renderJoin();
}

/* ---------- bar: one session model for the bar, the row marker and the detail panel ---------- */
function elapsed(since: number): string {
  const s = Math.max(0, Math.floor((Date.now() - since) / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

function renderBar(): void {
  const v = S.session;
  const bar = $("#sbar");
  bar.className = "sbar";
  window.clearTimeout(tick);
  if (v.phase === "playing" && v.server) {
    const label = esc(serverLabel(v.server));
    const addr = esc(`${v.server.host}:${v.server.port}`);
    bar.classList.add("playing");
    if (Date.now() < flashUntil) {
      bar.innerHTML = `<span class="dot" aria-hidden="true"></span><span class="grow sbar-flash">Connected to <b>${label}</b></span>`;
      tick = window.setTimeout(renderBar, flashUntil - Date.now());
    } else {
      bar.innerHTML = `<span class="dot" aria-hidden="true"></span><span class="grow">Playing on <b>${label}</b> <span class="muted">· ${addr} · <span id="elapsed">${elapsed(v.connectedAt ?? Date.now())}</span></span></span>
        <button type="button" class="btn flat" id="copyAddr">Copy address</button><button type="button" class="btn flat" id="leaveSrv">Leave server</button>`;
      $("#copyAddr").onclick = () => void navigator.clipboard.writeText(`${v.server!.host}:${v.server!.port}`);
      $("#leaveSrv").onclick = () => void api.leaveServer();
      tick = window.setTimeout(renderBar, 1000);
    }
    bar.hidden = false;
  } else if (v.gameOpen && !["launching", "connecting"].includes(v.phase)) {
    const ended = v.ended ? endedText(v.ended) : "Choose a server to join without restarting.";
    bar.classList.add("waiting");
    bar.innerHTML = `<span class="dot" aria-hidden="true"></span><span class="grow">The game is open <span class="muted">· not connected. ${esc(ended)}</span></span>
      <button type="button" class="btn flat" id="closeDE">Close the game</button>`;
    $("#closeDE").onclick = () => void api.closeGame();
    bar.hidden = false;
  } else bar.hidden = true;
}

function endedText(e: { reason: string; text: string }): string {
  switch (e.reason) {
    case "kicked":
      return e.text ? `You were kicked: “${e.text}”.` : "You were kicked from the server.";
    case "timed_out":
      return "The server stopped responding.";
    case "link_lost":
      return "The connection to the server was lost.";
    default:
      return "Choose a server to join without restarting.";
  }
}

/* ---------- joining dialog ---------- */
function renderJoin(): void {
  const v = S.session;
  const name = esc(v.server ? serverLabel(v.server) : "the server");
  let body: string;
  let onEscape: (() => void) | null = null;
  if (v.phase === "failed" && v.problem) {
    body = failedHtml(v, name);
    onEscape = dismiss;
  } else if (v.phase === "rejected" && v.reject) {
    body = rejectedHtml(v, name);
    onEscape = () => void api.dismissProblem();
  } else if (v.phase === "launching" || v.phase === "connecting") {
    body = stagesHtml(v, name);
    if (v.phase === "launching" && v.stage < STARTED) onEscape = () => void api.cancelJoin();
  } else return;

  const prevFocus = document.activeElement?.id;
  const prevNick = $opt<HTMLInputElement>("#newNick")?.value;
  const prevPw = $opt<HTMLInputElement>("#newPw");
  const prevPwState = prevPw
    ? { value: prevPw.value, keep: $<HTMLInputElement>("#newPw-keep").checked, shown: prevPw.type === "text" }
    : undefined;
  if (!dialogOpen())
    openDialog(`<div class="cbody" id="connBody">${body}</div><p class="sr" id="connLive" aria-live="polite"></p>`, {
      onEscape,
    });
  else {
    const holder = $opt("#connBody");
    if (!holder)
      openDialog(`<div class="cbody" id="connBody">${body}</div><p class="sr" id="connLive" aria-live="polite"></p>`, {
        onEscape,
      });
    else holder.innerHTML = body;
    setEscape(onEscape);
  }
  applyWidths($("#ov"));
  const live = $opt("#connLive");
  if (live && (v.phase === "launching" || v.phase === "connecting"))
    live.textContent =
      v.stage === STARTED && v.handoff
        ? handoffLabel()
        : STAGES[v.stage] + (v.stage >= CONNECTING ? ` ${v.server ? serverLabel(v.server) : ""}` : "") + queueText(v);
  const det = $opt<HTMLDetailsElement>("#cDet");
  if (det) det.ontoggle = () => (detOpen = det.open);
  bindJoin(v, prevNick);
  bindPasswordRetry(prevPwState);
  const again = prevFocus ? $opt("#" + prevFocus) : null;
  (again ?? $opt("#newPw") ?? $opt("#ov [data-autofocus]"))?.focus();
}

function stagesHtml(v: api.SessionView, name: string): string {
  const shown = stagesShown(v);
  const items = shown
    .map((t, i) => {
      const label =
        i >= CONNECTING
          ? `${t} ${name}${i === CONNECTING ? esc(queueText(v)) : ""}`
          : i === STARTED && v.handoff
            ? esc(handoffLabel())
            : t;
      const st = i < v.stage ? "done" : i === v.stage ? "cur" : "";
      const word = { done: "Done", cur: "In progress", "": "" }[st];
      return `<li class="stg ${st}"><i aria-hidden="true"></i><span>${label}</span><span class="w">${word}</span></li>`;
    })
    .join("");
  const pct = Math.round((100 * v.stage) / shown.length);
  let foot: string;
  if (v.phase === "launching" && v.stage < STARTED)
    foot = `<p class="foot-hint">Nothing has started yet. Cancel returns you to the server list.</p>
      <div class="row-end"><button type="button" class="btn flat" id="cCancel" data-autofocus>Cancel</button></div>`;
  else if (v.phase === "launching")
    foot = `<p class="foot-hint">The game is starting. Canceling now also closes it.</p>
      <div class="row-end"><button type="button" class="btn flat" id="cCancel" data-autofocus>Cancel and close the game</button></div>`;
  else
    foot = `<p class="foot-hint">To pick a different server, the game stays open on its connect screen.</p>
      <div class="row-end"><button type="button" class="btn flat" id="cOther" data-autofocus>Choose another server</button><button type="button" class="btn flat" id="cCloseDE">Close the game</button></div>`;
  return `<h3 id="dlgTitle">Joining ${name}</h3><div class="sub">Nickname ${esc(v.nick)}</div>
    <ol class="stages" aria-label="Progress">${items}</ol>
    <div class="prog" role="progressbar" aria-label="Joining" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${pct}"><b data-pct="${pct}"></b></div>
    ${detailsHtml(v)}${foot}`;
}

function detailsHtml(v: api.SessionView): string {
  const d = v.details;
  const rows = [
    d.files !== null ? `DarqlineMP files: ${d.files} checked against the signed manifest` : "",
    d.gameBuild ? `Game version ${esc(d.gameBuild)}` : "",
    S.st.game ? `Installation: ${esc(api.SOURCE_NAMES[S.st.game.source])}` : "",
    d.pid !== null ? `Game process ${d.pid}` : "",
    v.server
      ? `Server: <span class="mono">${esc(`${v.server.host}:${v.server.port}`)}</span>${d.protocol !== null ? ` · protocol ${d.protocol}` : ""}`
      : "",
    d.clientVersion ? `Client ${esc(d.clientVersion)}` : "",
  ].filter(Boolean);
  return `<details class="tech" id="cDet" ${detOpen ? "open" : ""}><summary>Details</summary><div class="tbody">${rows.map((r) => `<span>${r}</span>`).join("")}</div></details>`;
}

function banTerm(seconds: number): string {
  if (!seconds) return "This ban doesn't expire.";
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const parts = [
    d && `${d} day${d === 1 ? "" : "s"}`,
    h && `${h} hour${h === 1 ? "" : "s"}`,
    !d && m && `${m} minute${m === 1 ? "" : "s"}`,
  ]
    .filter(Boolean)
    .join(", ");
  return `Time left: ${parts || "less than a minute"}.`;
}

const REJECTS: Record<string, string> = {
  server_full: "The server is full.",
  too_many_connections: "Too many connections come from your network.",
  refused: "The server didn't let you join.",
  auth_unavailable: "The server's login isn't working right now. Try again later.",
  invalid_credential:
    "The server didn't accept the sign-in key DarqlineMP made for it. Update the launcher and try again.",
  no_answer: "The server didn't answer. It may be offline, or it runs a different DarqlineMP version.",
  bad_request: "DarqlineMP couldn't send this request. Update the launcher and try again.",
  network_error: "A network error on this computer stopped the connection.",
  identity_changed:
    "The server's identity doesn't match the expected one, so DarqlineMP didn't connect. Another server may be pretending to be it.",
};

const PASSWORD_REJECTS: Record<string, [string, string]> = {
  wrong_password: ["The password is wrong.", "Check it with the server owner and try again. The game stays open."],
  remembered: [
    "The remembered password no longer works.",
    "It was removed from this computer. Enter the new one; the game stays open.",
  ],
  password_attempts: [
    "Too many wrong passwords.",
    "This server stopped checking passwords from your address for a while. The game stays open.",
  ],
};

const waitLeft = () => Math.max(0, Math.ceil((passwordWaitUntil - Date.now()) / 1000));

function rejectedHtml(v: api.SessionView, name: string): string {
  const r = v.reject!;
  const nickIssue = r.reason === "name_taken" || r.reason === "invalid_name";
  const passwordIssue = r.reason === "wrong_password" || r.reason === "password_attempts";
  let reason: string;
  if (passwordIssue) {
    const [head, body] = PASSWORD_REJECTS[r.remembered ? "remembered" : r.reason];
    const wait = r.reason === "password_attempts" ? waitLeft() : 0;
    reason = `<div class="reason" role="alert"><b>${head}</b><span>${body}</span></div>
      ${pwField("newPw")}
      <div class="row-end row-start"><button type="button" class="btn primary" id="retryPw" ${wait ? "disabled" : ""}>${wait ? `Try again in ${wait} s` : "Try again"}</button></div>`;
  } else if (r.reason === "banned") {
    const why = r.text ? `Reason given by the server: “${esc(r.text)}”<br>` : "";
    reason = `<div class="reason" role="alert"><b>You're banned from this server.</b><span>${why}${banTerm(r.banSeconds)} This ban applies only to this server.</span></div>`;
  } else if (nickIssue) {
    const head =
      r.reason === "name_taken"
        ? `Someone on this server is already using the nickname “${esc(v.nick)}”.`
        : `This server didn't accept the nickname “${esc(v.nick)}”.`;
    reason = `<div class="reason" role="alert"><b>${head}</b><span>Choose another nickname and try again. The game stays open.</span></div>
      ${nickField("newNick", v.nick, "New nickname")}
      <div class="row-end row-start"><button type="button" class="btn primary" id="retry">Try again</button></div>`;
  } else {
    const text = r.reason === "refused" && r.text ? `Reason given by the server: “${esc(r.text)}”` : "";
    reason = `<div class="reason" role="alert"><b>${REJECTS[r.reason] ?? "The server refused the connection."}</b>${text ? `<span>${text}</span>` : ""}</div>`;
    if (r.reason === "identity_changed")
      reason += `<div class="row-end row-start"><button type="button" class="btn flat" id="cReview">Review the change</button></div>`;
  }
  return `<h3 id="dlgTitle">Couldn't join ${name}</h3><div class="sub">The game is open and waiting on the connect screen.</div>
    ${reason}${detailsHtml(v)}
    <div class="row-end"><button type="button" class="btn ${nickIssue || passwordIssue ? "flat" : "primary"}" id="cOther" ${nickIssue || passwordIssue ? "" : "data-autofocus"}>Choose another server</button><button type="button" class="btn flat" id="cCloseDE">Close the game</button></div>`;
}

const PROBLEMS: Record<string, { title: string; text: string }> = {
  files_damaged: {
    title: "DarqlineMP files are damaged",
    text: "Some DarqlineMP files don't match the signed release, so the game wasn't started. Repair downloads them again.",
  },
  no_client: {
    title: "DarqlineMP isn't ready yet",
    text: "The DarqlineMP client is still downloading, or its download stopped. Updates shows its progress.",
  },
  repairing: {
    title: "DarqlineMP is being repaired",
    text: "Repair is downloading files of this version again. Updates shows its progress; try again when it's done.",
  },
  no_game: {
    title: "Choose your game installation",
    text: "DarqlineMP doesn't know which installation to start. Choose it in Settings.",
  },
  bad_build: {
    title: "This game version isn't supported yet",
    text: "The game wasn't started, and no files were changed. If the game was updated recently, DarqlineMP needs an update too.",
  },
  start: {
    title: "The game couldn't be started",
    text: "For the Steam copy, make sure Steam is installed. For any other copy, check that the game is still in its folder.",
  },
  game_not_started: {
    title: "The game didn't start",
    text: "The game has two minutes to show its window. For the Steam copy, open Steam and sign in first, then try again.",
  },
  wrong_copy: {
    title: "A different copy of the game started",
    text: "DarqlineMP checked another installation, so it didn't load into this one. Check the game installation in Settings.",
  },
  game_exited: {
    title: "The game closed while starting",
    text: "Try again. If it keeps closing, check that the game runs without DarqlineMP.",
  },
  inject: { title: "DarqlineMP couldn't start in the game", text: "Your antivirus may have blocked it. Try again." },
  client_not_started: {
    title: "DarqlineMP didn't start in the game",
    text: "The game is open, but DarqlineMP doesn't answer. This game version may not be supported. Close the game and try again.",
  },
  channel_version: {
    title: "The launcher and the client don't match",
    text: "Update DarqlineMP, then start the game again.",
  },
  address: { title: "The server address wasn't found", text: "Check the address and your internet connection." },
  not_connected: { title: "DarqlineMP isn't answering in the game", text: "Close the game and try again." },
};

/** The store of the chosen installation, for a copy that its store starts again. */
function storeName(): string {
  return S.st.game ? api.SOURCE_NAMES[S.st.game.source] : "the store";
}

/** A chosen folder's copy has no known store: whatever restarts it is only waited for. */
function handoffLabel(): string {
  return !S.st.game || S.st.game.source === "folder"
    ? "Waiting for the game to start again"
    : `Waiting for ${storeName()} to start the game`;
}

function storeProblem(kind: string): { title: string; text: string } | undefined {
  const store = storeName();
  if (kind === "store_not_running")
    return {
      title: `${store} isn't running`,
      text: `The game closed for ${store} to start it, but ${store} isn't running. Open ${store}, sign in, then try again.`,
    };
  if (kind === "handoff_timeout")
    return {
      title: `${store} didn't start the game`,
      text: `The game closed for ${store} to start it, and it didn't start within two minutes. Check ${store} for a sign-in, update or other prompt, then try again.`,
    };
  return undefined;
}

function failedHtml(v: api.SessionView, name: string): string {
  const p = v.problem!;
  if (p.kind === "already_running")
    return `<h3 id="dlgTitle">The game is already running</h3>
      <div class="reason"><b>Close it to play on DarqlineMP.</b><span>DarqlineMP has to start together with the game. Any unsaved progress will be lost.</span></div>
      <div class="row-end"><button type="button" class="btn flat" id="pCancel">Cancel</button><button type="button" class="btn primary" id="pCloseRun" data-autofocus>Close the game</button></div>`;
  const known = PROBLEMS[p.kind] ??
    storeProblem(p.kind) ?? { title: `Couldn't join ${name}`, text: "Something went wrong. Try again." };
  const settings = ["no_game", "bad_build", "wrong_copy"].includes(p.kind);
  const fix =
    p.kind === "files_damaged"
      ? `<button type="button" class="btn flat" id="pRepair">Repair</button>`
      : p.kind === "no_client" || p.kind === "repairing"
        ? `<button type="button" class="btn flat" id="pUpdates">Open Updates</button>`
        : "";
  const tech = p.detail
    ? `<details class="tech"><summary>Technical details</summary><div class="tbody"><span class="mono">${esc(p.detail)}</span></div></details>`
    : "";
  const close = v.gameOpen ? `<button type="button" class="btn flat" id="cCloseDE">Close the game</button>` : "";
  return `<h3 id="dlgTitle">${esc(known.title)}</h3>
    <div class="reason" role="alert"><span>${esc(known.text)}</span></div>${tech}
    <div class="row-end">${close}${fix}${settings ? `<button type="button" class="btn flat" id="pSettings">Open Settings</button>` : ""}<button type="button" class="btn primary" id="pOk" data-autofocus>OK</button></div>`;
}

function dismiss(): void {
  void api.dismissProblem();
  S.joining = false;
  closeDialog();
}

/** The password field of a refusal: kept across re-renders; after `password_attempts` the button waits out the time. */
function bindPasswordRetry(prev: { value: string; keep: boolean; shown: boolean } | undefined): void {
  window.clearInterval(passwordTick);
  const button = $opt<HTMLButtonElement>("#retryPw");
  if (!button) return;
  const retry = () => {
    if (button.disabled) return;
    const pw = pwValue("newPw");
    if (pw) void api.retryPassword(pw.password, pw.remember);
  };
  bindPw("newPw", retry, prev?.value);
  if (prev) {
    $<HTMLInputElement>("#newPw-keep").checked = prev.keep;
    if (prev.shown) $<HTMLButtonElement>("#newPw-show").click();
  }
  button.onclick = retry;
  if (passwordWaitUntil)
    passwordTick = window.setInterval(() => {
      const left = waitLeft();
      button.disabled = left > 0;
      button.textContent = left > 0 ? `Try again in ${left} s` : "Try again";
      if (!left || !button.isConnected) window.clearInterval(passwordTick);
    }, 1000);
}

function bindJoin(v: api.SessionView, prevNick: string | undefined): void {
  const on = (id: string, fn: () => void) => {
    const el = $opt(id);
    if (el) el.onclick = fn;
  };
  on("#cCancel", () => void api.cancelJoin());
  on("#cOther", () => {
    if (v.phase === "rejected") void api.dismissProblem();
    else void api.leaveServer();
    S.joining = false;
    closeDialog();
  });
  on("#cCloseDE", () => {
    void api.closeGame();
    S.joining = false;
    closeDialog();
  });
  on("#cReview", () => {
    const server = v.server;
    void api.dismissProblem();
    S.joining = false;
    closeDialog();
    if (server) startJoin(server); // asks the server again and shows what changed
  });
  on("#pOk", dismiss);
  on("#pCancel", dismiss);
  on("#pSettings", () => {
    dismiss();
    S.screen = "settings";
    render();
  });
  on("#pRepair", () => {
    dismiss();
    void api.repairClient();
    S.screen = "updates";
    render();
  });
  on("#pUpdates", () => {
    dismiss();
    S.screen = "updates";
    render();
  });
  on("#pCloseRun", () => {
    const server = v.server;
    api.closePlainGame().then(() => {
      if (server) window.setTimeout(() => startJoin(server), 1500); // let the closed SA DE exit before the next start
    });
  });
  const input = $opt<HTMLInputElement>("#newNick");
  if (input) {
    if (prevNick !== undefined) input.value = prevNick;
    const retry = $<HTMLButtonElement>("#retry");
    bindNick("newNick", (ok) => (retry.disabled = !ok));
    retry.onclick = async () => {
      await api.retryNick(input.value);
      S.st = await api.launcherState(); // the new nickname is saved
      render();
    };
  }
}
