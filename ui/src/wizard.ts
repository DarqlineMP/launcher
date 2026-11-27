// First run: license and Privacy Notice, the SA DE installation, the nickname. Until it is done the sidebar has no
// navigation, nickname or status.
import * as api from "./api";
import { docDialog, docHtml } from "./docs";
import { $, $$, applyWidths, esc } from "./dom";
import { bindNick, nickField } from "./nick";
import { checkCrash } from "./crash";
import { takeLink } from "./servers";
import { render, S, type WizardStep } from "./state";

export const STEPS: { key: WizardStep; title: string }[] = [
  { key: "eula", title: "License and privacy" },
  { key: "detect", title: "Game installation" },
  { key: "nick", title: "Nickname" },
];

/** The first step not done yet; null when setup is complete. */
export function pendingStep(): WizardStep | null {
  const st = S.st;
  // On a first run the documents are those of the version being downloaded; the client may still be on its way.
  if (!st.licenseAccepted || !st.privacyAcknowledged) return "eula";
  if (!st.game) return "detect";
  if (!st.nick) return "nick";
  return null;
}

let shown: WizardStep | null = null;
/** The license step is waiting for the first download to bring the documents. */
let waiting = false;

/** Called on every update event: a waiting license step draws again. */
export function refreshWizard(): void {
  if (S.wizStep === "eula" && waiting) {
    waiting = false;
    void renderEula();
  }
}

/** Draws the current step once: a session event re-rendering the page must not reset what the player entered. */
export function renderWizard(): void {
  if (shown === S.wizStep) return;
  shown = S.wizStep;
  const k = STEPS.findIndex((s) => s.key === S.wizStep);
  $("#steps").innerHTML = STEPS.map(
    (s, i) =>
      `<li class="step ${i < k ? "done" : i === k ? "cur" : ""}" ${i === k ? 'aria-current="step"' : ""}><i aria-hidden="true"></i>${s.title}${i < k ? '<span class="sr"> (done)</span>' : ""}</li>`,
  ).join("");
  if (S.wizStep === "eula") void renderEula();
  else if (S.wizStep === "detect") void renderDetect();
  else renderNick();
}

async function next(step: WizardStep | null): Promise<void> {
  S.st = await api.launcherState();
  const pending = pendingStep();
  if (pending === null) {
    S.screen = "list";
    render();
    await takeLink();
    await checkCrash();
    return;
  }
  S.wizStep = step ?? pending;
  render();
}

/** Before the documents are here: the first download's progress, or why it stopped. */
function eulaWait(): string {
  const u = S.update;
  if (u.state === "failed") {
    const detail = "detail" in u.error ? u.error.detail : "";
    return `<div class="reason" role="alert"><b>DarqlineMP couldn't be downloaded.</b>
      <span>Check your internet connection and try again.</span></div>
      <details class="tech"><summary>Technical details</summary><div class="tbody"><span class="mono">${esc(detail)}</span></div></details>
      <div class="row-end"><button type="button" class="btn primary" id="dlRetry">Try again</button></div>`;
  }
  const n = u.state === "downloading" && u.total ? Math.floor((u.done * 100) / u.total) : 0;
  return `<p class="lead">Getting the DarqlineMP client ready. The license appears here in a moment.</p>
    <div class="prog" role="progressbar" aria-label="Download" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${n}"><b data-pct="${n}"></b></div>
    <p class="hint" role="status">${u.state === "downloading" ? `Downloading · ${n}%` : "Checking for the latest version…"}</p>`;
}

async function renderEula(): Promise<void> {
  const pane = $("#wpane");
  const u = S.update;
  const docsHere =
    S.st.client || (u.state === "downloading" && u.documents) || ["license", "declined"].includes(u.state);
  if (!docsHere) {
    waiting = true;
    pane.innerHTML = eulaWait();
    applyWidths(pane);
    const retry = document.getElementById("dlRetry");
    if (retry) retry.onclick = () => void api.checkUpdates();
    return;
  }
  let docs: api.Documents;
  try {
    docs = await api.documents();
  } catch (e) {
    pane.innerHTML = `<div class="reason" role="alert"><b>The license text couldn't be read.</b><span>${esc(e)}</span></div>`;
    return;
  }
  pane.innerHTML = `
    <p class="lead">Read and accept the license before you play. You can also save a copy.</p>
    <div class="doc" tabindex="0" aria-label="DarqlineMP Client License, full text">${docHtml(docs.license.text)}</div>
    <label class="check"><input type="checkbox" id="c1"><span>I agree to the DarqlineMP Client License, version ${esc(docs.license.version)}</span></label>
    <label class="check"><input type="checkbox" id="c2"><span>I have read the <button type="button" class="link" id="readPrivacy">Privacy Notice</button>, version ${esc(docs.privacy.version)}</span></label>
    <div class="row-end"><span class="grow" id="saveMsg" role="status"></span><button type="button" class="btn flat" id="saveCopy">Save a copy</button><button type="button" class="btn primary" id="eulaNext" disabled>Continue</button></div>`;
  const c1 = $<HTMLInputElement>("#c1");
  const c2 = $<HTMLInputElement>("#c2");
  const cont = $<HTMLButtonElement>("#eulaNext");
  const update = () => (cont.disabled = !(c1.checked && c2.checked));
  c1.onchange = update;
  c2.onchange = update;
  $("#readPrivacy").onclick = () => docDialog("DarqlineMP Privacy Notice", docs.privacy.version, docs.privacy.text);
  $("#saveCopy").onclick = async () => {
    try {
      if (await api.saveDocument("license")) $("#saveMsg").textContent = "✓ Saved";
    } catch (e) {
      $("#saveMsg").textContent = `Couldn't save: ${e}`;
    }
  };
  cont.onclick = async () => {
    await api.acceptDocuments(docs.license.version, docs.privacy.version);
    await next(null);
  };
}

function statusHtml(x: api.InstallStatus): string {
  return x.build
    ? `<span class="st ok">✓ Version ${esc(x.build)} · supported</span>`
    : `<span class="st bad">✕ Unsupported version</span>`;
}

async function renderDetect(): Promise<void> {
  const pane = $("#wpane");
  pane.innerHTML = `
    <p class="lead">Choose your copy of Grand Theft Auto: San Andreas – The Definitive Edition to play with. DarqlineMP checks it before every launch and never changes its files.</p>
    <div class="found" id="found" role="radiogroup" aria-label="Game installations"><p class="hint" role="status">Looking for the game…</p></div>
    <p class="hint" id="detectHint" aria-live="polite"></p>
    <div class="row-end"><span class="grow">Not listed? Choose the folder that contains the game.</span><button type="button" class="btn ghost" id="pickFolder">Choose folder…</button><button type="button" class="btn primary" id="detectNext" disabled>Continue</button></div>`;
  $("#pickFolder").onclick = pickFolder;
  $("#detectNext").onclick = async () => {
    const x = S.installs[S.instSel];
    try {
      await api.setGame(x.source, x.exe);
      await next(null);
    } catch (e) {
      $("#detectHint").textContent = String(e);
    }
  };
  try {
    S.installs = await api.gameInstalls();
  } catch (e) {
    S.installs = [];
    $("#detectHint").textContent = String(e);
  }
  const supported = S.installs.findIndex((x) => x.build);
  S.instSel = Math.max(supported, 0);
  renderInstalls();
}

async function pickFolder(): Promise<void> {
  try {
    const picked = await api.chooseGameFolder();
    if (!picked) return;
    const at = S.installs.findIndex((x) => x.exe.toLowerCase() === picked.exe.toLowerCase());
    if (at >= 0) S.instSel = at;
    else {
      S.installs.push(picked);
      S.instSel = S.installs.length - 1;
    }
    renderInstalls();
  } catch (e) {
    $("#detectHint").textContent = String(e);
  }
}

export function renderInstalls(): void {
  const found = $("#found");
  if (!S.installs.length) {
    found.innerHTML = `<p class="hint">The game wasn't found. Choose the folder that contains it.</p>`;
    $<HTMLButtonElement>("#detectNext").disabled = true;
    return;
  }
  found.innerHTML = S.installs
    .map(
      (
        x,
        i,
      ) => `<div class="inst" role="radio" aria-checked="${i === S.instSel}" tabindex="${i === S.instSel ? 0 : -1}" data-i="${i}">
    <span class="r" aria-hidden="true"></span><b>${esc(api.SOURCE_NAMES[x.source])}</b>${statusHtml(x)}<span class="path">${esc(x.exe)}</span></div>`,
    )
    .join("");
  const pick = (i: number) => {
    S.instSel = i;
    renderInstalls();
    $(`.inst[data-i="${i}"]`).focus();
  };
  const n = S.installs.length;
  $$("#found .inst").forEach((el, i) => {
    el.onclick = () => pick(i);
    el.onkeydown = (e) => {
      if (["ArrowDown", "ArrowRight"].includes(e.key)) {
        e.preventDefault();
        pick((i + 1) % n);
      } else if (["ArrowUp", "ArrowLeft"].includes(e.key)) {
        e.preventDefault();
        pick((i + n - 1) % n);
      } else if (e.key === " ") {
        e.preventDefault();
        pick(i);
      }
    };
  });
  const ok = !!S.installs[S.instSel]?.build;
  $<HTMLButtonElement>("#detectNext").disabled = !ok;
  const hint = $("#detectHint");
  hint.textContent = ok
    ? ""
    : "This installation has a game version that DarqlineMP doesn't support yet. Choose another installation, or wait for a DarqlineMP update.";
  hint.className = ok ? "hint" : "hint errs";
}

function renderNick(): void {
  $("#wpane").innerHTML = `
    <p class="lead">Choose the nickname other players will see. A server may reject it if it is invalid or already in use.</p>
    ${nickField("wizNick", S.st.nick, "Nickname")}
    <div class="row-end"><span class="grow">No DarqlineMP account is required. Your nickname is sent only to the server you join.</span><button type="button" class="btn primary" id="nickFinish" disabled>Finish</button></div>`;
  const finish = $<HTMLButtonElement>("#nickFinish");
  bindNick("wizNick", (ok) => (finish.disabled = !ok));
  finish.onclick = async () => {
    await api.setNick($<HTMLInputElement>("#wizNick").value);
    await next(null);
  };
}
