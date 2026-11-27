// The Updates screen: one client update state at a time (update.rs), the waiting license, and the launcher's own
// update (selfupdate.rs).
import * as api from "./api";
import { closeDialog, openDialog } from "./dialog";
import { docHtml } from "./docs";
import { $, $opt, applyWidths, esc } from "./dom";
import { render, S } from "./state";

const mb = (bytes: number) => `${(bytes / 1048576).toFixed(1)} MB`;
const pct = (u: { done: number; total: number }) => (u.total ? Math.floor((u.done * 100) / u.total) : 100);

/** The sidebar flag of Updates; empty when nothing needs attention. */
export function updateFlag(): string {
  const u = S.update;
  if (u.state === "license") return "License";
  if (u.state === "failed") return "Failed";
  if (u.state === "downloading") return `${pct(u)}%`;
  if (u.state === "installing" || u.state === "checking") return "…";
  return "";
}

function failure(u: Extract<api.UpdateState, { state: "failed" }>): { title: string; text: string } {
  const still = S.st.client
    ? `Client ${esc(S.st.client.version)} still works.`
    : "DarqlineMP can be played once it is downloaded.";
  switch (u.error.kind) {
    case "network":
      return {
        title: "Couldn't check for updates",
        text: `The DarqlineMP update service didn't answer. Check your internet connection. ${still}`,
      };
    case "signature":
      return {
        title: "The update couldn't be installed",
        text: `The update didn't match the DarqlineMP project signature, so nothing was installed. ${still}`,
      };
    case "file":
      return {
        title: "The update couldn't be installed",
        text: `A downloaded file didn't match the DarqlineMP project signature, so nothing was installed. ${still}`,
      };
    case "disk":
      return {
        title: "The update couldn't be saved",
        text: `Check that the disk has free space and try again. ${still}`,
      };
    case "access":
      return {
        title: "DarqlineMP can't save to its folder",
        text: `Windows doesn't let DarqlineMP write to ${esc(u.error.detail)}. Reinstall DarqlineMP into a folder of your own, such as the one the installer suggests. ${still}`,
      };
    case "game_running":
      return { title: "Close the game first", text: "DarqlineMP files can't be repaired while the game is running." };
  }
}

function clientBlock(): string {
  const u = S.update;
  const installed = S.st.client?.version;
  switch (u.state) {
    case "idle":
    case "checking":
      return `<div class="upd" role="status"><div><h4>Checking for updates…</h4><p>This takes a few seconds.</p></div></div>`;
    case "up_to_date": {
      const at = new Date(u.checkedAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      return `<div class="upd"><div><h4>DarqlineMP is up to date</h4><p>Client ${esc(installed ?? "")} · checked today at ${at}</p></div>
        <button type="button" class="btn ghost" id="updCta">Check for updates</button></div>`;
    }
    case "downloading": {
      const title = installed ? `Client ${esc(u.version)} is available` : `Downloading DarqlineMP ${esc(u.version)}`;
      const size = u.total ? `Downloading ${mb(u.total)} · ${pct(u)}%` : "Checking the downloaded files…";
      return `<div class="upd"><div><h4>${title}</h4><p role="status">${size}</p></div><span></span>
        <div class="prog" role="progressbar" aria-label="Download" data-tip="Every file is checked against the DarqlineMP project signature before it can be installed." aria-valuemin="0" aria-valuemax="100" aria-valuenow="${pct(u)}"><b data-pct="${pct(u)}"></b></div></div>`;
    }
    case "license":
      return `<div class="upd"><div><h4>Client ${esc(u.version)} comes with an updated license</h4><p>Review the DarqlineMP Client License, version ${esc(u.license)}. The update is installed only after you accept it.</p><p class="okline">✓ Downloaded and verified with the DarqlineMP project signature</p></div>
        <button type="button" class="btn primary" id="updCta">Review license</button></div>
        ${installed ? `<div class="callout">Until then, client ${esc(installed)} keeps working. Servers that require ${esc(u.version)} won't be available.</div>` : ""}`;
    case "installing":
      return `<div class="upd"><div><h4>Installing the update…</h4><p role="status">Client ${esc(u.version)}</p></div></div>`;
    case "failed": {
      const f = failure(u);
      return `<div class="upd"><div><h4 role="alert">${f.title}</h4><p>${f.text}</p></div>
        <button type="button" class="btn primary" id="updCta">Try again</button></div>`;
    }
    case "declined":
      return `<div class="upd"><div><h4>Update not installed</h4><p>You declined the DarqlineMP Client License, version ${esc(u.license)}, so client ${esc(u.version)} wasn't installed.${installed ? ` Client ${esc(installed)} keeps working.` : ""} Servers that require ${esc(u.version)} won't be available until you install it.</p></div>
        <button type="button" class="btn ghost" id="updCta">Review license</button></div>`;
  }
}

function launcherLine(): string {
  const s = S.self;
  const state =
    s.state === "up_to_date"
      ? "Up to date"
      : s.state === "checking"
        ? "Checking…"
        : s.state === "installing"
          ? `Updating to ${esc(s.version)}…`
          : s.state === "postponed"
            ? `Version ${esc(s.version)} installs next time you open the launcher`
            : s.state === "failed"
              ? "Couldn't check for updates"
              : "Development copy";
  const how = s.state === "off" ? "Updates only when installed" : "Updates itself when you open it";
  return `<div class="sec"><h4>Launcher</h4><div class="opt"><span class="lbl">Launcher ${esc(S.st.launcherVersion)}<small>${state}</small></span><span class="val">${how}</span><span></span></div></div>`;
}

function techHtml(): string {
  const u = S.update;
  const detail = u.state === "failed" && "detail" in u.error ? `<span class="mono">${esc(u.error.detail)}</span>` : "";
  const self = S.self.state === "failed" ? `<span class="mono">Launcher: ${esc(S.self.detail)}</span>` : "";
  return `<details class="tech"><summary>Technical details</summary><div class="tbody">
    <span>Manifest signed with the DarqlineMP project key; every file is checked by its SHA-256</span>
    <span>Channel ${esc(S.st.channel)} · <span class="mono">${esc(S.st.updatesUrl)}</span></span>${detail}${self}</div></details>`;
}

export function renderUpdates(): void {
  const pad = $("#updPad");
  const open = $opt<HTMLDetailsElement>("#updPad details.tech")?.open;
  pad.innerHTML = clientBlock() + (S.update.state === "checking" ? "" : techHtml()) + launcherLine();
  applyWidths(pad);
  if (open) $<HTMLDetailsElement>("#updPad details.tech").open = true;
  const cta = $opt("#updCta");
  if (!cta) return;
  const u = S.update;
  cta.onclick =
    u.state === "license" || u.state === "declined"
      ? () => void licenseDialog()
      : u.state === "failed" && u.error.kind === "game_running"
        ? () => void api.repairClient()
        : () => void api.checkUpdates();
}

/** The license of the waiting update. Review later keeps it waiting; Decline keeps the installed client. */
async function licenseDialog(): Promise<void> {
  let docs: api.Documents;
  try {
    docs = await api.documents(true);
  } catch (e) {
    openDialog(
      `<h3 id="dlgTitle">The license couldn't be read</h3><div class="reason" role="alert"><span>${esc(e)}</span></div>
      <div class="row-end"><button type="button" class="btn primary" id="licOkErr" data-autofocus>OK</button></div>`,
      { onEscape: closeDialog },
    );
    $("#licOkErr").onclick = closeDialog;
    return;
  }
  const installed = S.st.client?.version;
  const keeps = installed ? `client ${esc(installed)} keeps working` : "nothing is installed";
  openDialog(
    `<h3 id="dlgTitle">DarqlineMP Client License</h3>
    <div class="sub">Version ${esc(docs.license.version)}${S.st.client ? ` · replaces version ${esc(S.st.client.licenseVersion)}` : ""}</div>
    <div class="doc" tabindex="0" aria-label="License full text">${docHtml(docs.license.text)}</div>
    <label class="check"><input type="checkbox" id="licOk"><span>I agree to the DarqlineMP Client License, version ${esc(docs.license.version)}</span></label>
    <label class="check"><input type="checkbox" id="privOk"><span>I have read the Privacy Notice, version ${esc(docs.privacy.version)}</span></label>
    <p class="foot-hint m0">Review later asks again next time. Decline skips this update; ${keeps}.</p>
    <div class="row-end"><span class="grow" id="licMsg" role="status"></span><button type="button" class="btn flat" id="licSave">Save a copy</button><button type="button" class="btn flat" id="licLater" data-autofocus>Review later</button><button type="button" class="btn flat" id="licNo">Decline</button><button type="button" class="btn primary" id="licYes" disabled>Accept and continue</button></div>`,
    { onEscape: closeDialog },
  );
  const yes = $<HTMLButtonElement>("#licYes");
  const both = () =>
    (yes.disabled = !($<HTMLInputElement>("#licOk").checked && $<HTMLInputElement>("#privOk").checked));
  $("#licOk").onchange = both;
  $("#privOk").onchange = both;
  $("#licLater").onclick = closeDialog;
  $("#licSave").onclick = async () => {
    try {
      if (await api.saveDocument("license", true)) $("#licMsg").textContent = "✓ Saved";
    } catch (e) {
      $("#licMsg").textContent = `Couldn't save: ${e}`;
    }
  };
  $("#licNo").onclick = async () => {
    await api.declineUpdate().catch(() => {});
    closeDialog();
    render();
  };
  yes.onclick = async () => {
    try {
      await api.acceptDocuments(docs.license.version, docs.privacy.version, true);
      closeDialog();
      $opt("#updPad")?.focus();
    } catch (e) {
      $("#licMsg").textContent = String(e);
    }
  };
}
