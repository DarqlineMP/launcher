// Settings: nickname (saved automatically), the SA DE installation, the window, the Discord status, crash reports,
// versions and legal texts.
import * as api from "./api";
import { closeDialog, openDialog } from "./dialog";
import { docDialog } from "./docs";
import { $, esc } from "./dom";
import { bindNick, nickField } from "./nick";
import { render, S } from "./state";
import { renderInstalls } from "./wizard";

let savedTimer: number | undefined;
/** The last Discord setting save: the next one waits for it. */
let discordSave: Promise<unknown> = Promise.resolve();

export function renderSettings(): void {
  const st = S.st;
  const game = st.game ? `<span class="val mono">${esc(st.game.exe)}</span>` : `<span class="val">Not chosen</span>`;
  // Until the player acknowledged a Privacy Notice that describes sending, reports only stay on this computer.
  const sending = st.reportsAvailable
    ? `<div class="opt"><span class="lbl">Send automatically<small>Turning it off withdraws consent; reports already sent stay</small></span><label class="check"><input type="checkbox" id="sendAuto" ${st.sendReports ? "checked" : ""}> Send crash reports without asking, without the memory dump</label><span class="saved" id="sendMsg" role="status"></span></div>
      <div class="opt"><span class="lbl">Installation ID<small>Sent with every report; write to contact@darqline.com with it to have your reports deleted</small></span><span class="val mono">${st.installationId ? esc(st.installationId) : "None yet: the first report you send creates it"}</span><span class="btns"><button type="button" class="btn flat" id="copyId" ${st.installationId ? "" : "disabled"}>Copy</button><button type="button" class="btn flat" id="resetId" ${st.installationId ? "" : "disabled"}>Reset</button></span></div>`
    : "";
  $("#setPad").innerHTML = `
    <div class="sec"><h4>Player</h4>
      <div class="opt top"><span class="lbl">Nickname<small>Saved automatically</small></span><div>${nickField("setNick", st.nick, "Nickname")}<div class="saved" id="savedMsg" role="status"></div></div><span></span></div></div>
    <div class="sec"><h4>Game</h4>
      <div class="opt"><span class="lbl">Installation<small>${st.game ? esc(api.SOURCE_NAMES[st.game.source]) : "Required to play"}</small></span>${game}<button type="button" class="btn flat" id="changeGame">Change</button></div></div>
    <div class="sec"><h4>Window</h4>
      <div class="opt"><span class="lbl">Close button<small>The launcher hides while the game is running</small></span><label class="check"><input type="checkbox" id="keepTray" ${st.closeToTray !== false ? "checked" : ""}> Keep DarqlineMP running in the notification area</label><span class="saved" id="trayMsg" role="status"></span></div></div>
    <div class="sec"><h4>Discord</h4>
      <div class="opt"><span class="lbl">Activity status<small>Shown while you play if the Discord app is running</small></span><label class="check"><input type="checkbox" id="discordServer" ${st.discordServer ? "checked" : ""}> Show the server and its mode</label><span class="saved" id="discordMsg" role="status"></span></div></div>
    <div class="sec"><h4>Reports</h4>
      <div class="opt"><span class="lbl">Crash reports<small>${st.reportsAvailable ? "Stored locally · sent only with your approval" : "Saved on this computer only"}</small></span><span class="val mono">%LOCALAPPDATA%\\DarqlineMP\\Crashes</span><button type="button" class="btn flat" id="openCrashes">Open folder</button></div>
      ${sending}
      <div class="opt"><span class="lbl">Logs</span><span class="val mono">%LOCALAPPDATA%\\DarqlineMP\\Logs</span><button type="button" class="btn flat" id="openLogs">Open folder</button></div></div>
    <div class="sec"><h4>About</h4>
      <div class="opt"><span class="lbl">Launcher ${esc(st.launcherVersion)} · MPL-2.0</span><span class="val mono">github.com/DarqlineMP/launcher</span><span></span></div>
      <div class="opt"><span class="lbl">Client ${esc(st.client?.version ?? "not installed")}<small>DarqlineMP Client License</small></span><span class="val">Runs inside the game. Closed source.</span><button type="button" class="btn flat" id="viewLicense" ${st.client ? "" : "disabled"}>View license</button></div>
      <div class="opt"><span class="lbl">Privacy Notice</span><span class="val">What DarqlineMP processes and for how long</span><button type="button" class="btn flat" id="viewPrivacy" ${st.client ? "" : "disabled"}>View</button></div>
      <details class="tech"><summary>Technical information</summary><div class="tbody">
        <span>Protocol ${esc(st.client?.protocol ?? "unknown")}</span>
        <span>Supported game versions: ${esc(st.client?.gameBuilds.join(", ") || "none")}</span></div></details></div>`;
  bindNick("setNick", (ok, value) => {
    window.clearTimeout(savedTimer);
    const msg = $("#savedMsg");
    if (!ok || value === S.st.nick) {
      msg.textContent = "";
      return;
    }
    savedTimer = window.setTimeout(async () => {
      try {
        await api.setNick(value);
        S.st.nick = value;
        render();
        $("#savedMsg").textContent = "✓ Saved";
      } catch {
        $("#savedMsg").textContent = "Couldn't save the nickname. Try again.";
      }
    }, 500);
  });
  const keep = $<HTMLInputElement>("#keepTray");
  keep.onchange = async () => {
    try {
      await api.setCloseToTray(keep.checked);
      S.st.closeToTray = keep.checked;
      $("#trayMsg").textContent = "✓ Saved";
    } catch {
      keep.checked = !keep.checked;
      $("#trayMsg").textContent = "Couldn't save. Try again.";
    }
  };
  const discord = $<HTMLInputElement>("#discordServer");
  discord.onchange = () => {
    const on = discord.checked;
    // Taken at once: saving republishes the session, and the page it redraws must show the new choice.
    S.st.discordServer = on;
    // Saves run in order, so quick clicks end on the last choice.
    const save = discordSave.then(() => api.setDiscordServer(on));
    discordSave = save.catch(() => undefined);
    save.then(
      () => {
        $("#discordMsg").textContent = "✓ Saved";
      },
      () => {
        if (S.st.discordServer !== on) return;
        S.st.discordServer = !on;
        $<HTMLInputElement>("#discordServer").checked = !on;
        $("#discordMsg").textContent = "Couldn't save. Try again.";
      },
    );
  };
  $("#changeGame").onclick = () => void gameDialog();
  if (st.reportsAvailable) bindReports();
  $("#openCrashes").onclick = () => void openFolder("crashes");
  $("#openLogs").onclick = () => void openFolder("logs");
  $("#viewLicense").onclick = async () => {
    const d = await api.documents();
    docDialog("DarqlineMP Client License", d.license.version, d.license.text);
  };
  $("#viewPrivacy").onclick = async () => {
    const d = await api.documents();
    docDialog("DarqlineMP Privacy Notice", d.privacy.version, d.privacy.text);
  };
}

function bindReports(): void {
  const auto = $<HTMLInputElement>("#sendAuto");
  auto.onchange = async () => {
    try {
      await api.setSendReports(auto.checked);
      S.st.sendReports = auto.checked;
      $("#sendMsg").textContent = auto.checked ? "✓ Saved" : "✓ Consent withdrawn";
    } catch {
      auto.checked = !auto.checked;
      $("#sendMsg").textContent = "Couldn't save. Try again.";
    }
  };
  $("#copyId").onclick = () => void navigator.clipboard.writeText(S.st.installationId ?? "");
  $("#resetId").onclick = resetDialog;
}

function resetDialog(): void {
  const id = S.st.installationId ?? "";
  openDialog(
    `<h3 id="dlgTitle">Reset the installation ID?</h3>
    <p class="m0">The next report you send gets a new ID and can't be linked to the reports sent before. Those keep the current ID, and you need it to have them deleted.</p>
    <p class="mono m0">${esc(id)}</p>
    <p class="addr-err m0" id="riErr" role="alert"></p>
    <div class="row-end"><button type="button" class="btn ghost" id="riCopy">Copy the ID</button><span class="grow"></span><button type="button" class="btn flat" id="riNo" data-autofocus>Cancel</button><button type="button" class="btn primary" id="riYes">Reset</button></div>`,
    { onEscape: closeDialog },
  );
  $("#riNo").onclick = closeDialog;
  $("#riCopy").onclick = () => void navigator.clipboard.writeText(id);
  $("#riYes").onclick = async () => {
    try {
      await api.resetInstallationId();
      S.st = await api.launcherState();
      closeDialog();
      render();
    } catch (e) {
      $("#riErr").textContent = `✕ ${String(e)}`;
    }
  };
}

async function openFolder(kind: "crashes" | "logs"): Promise<void> {
  try {
    await api.openFolder(kind);
  } catch (e) {
    openDialog(
      `<h3 id="dlgTitle">Couldn't open the folder</h3><p class="m0">${esc(String(e))}</p><div class="row-end"><button type="button" class="btn primary" id="ofOk" data-autofocus>Close</button></div>`,
      { onEscape: closeDialog },
    );
    $("#ofOk").onclick = closeDialog;
  }
}

async function gameDialog(): Promise<void> {
  openDialog(
    `<h3 id="dlgTitle">Game installation</h3>
    <div class="found" id="found" role="radiogroup" aria-label="Game installations"><p class="hint" role="status">Looking for the game…</p></div>
    <p class="hint" id="detectHint" aria-live="polite"></p>
    <div class="row-end"><button type="button" class="btn ghost" id="pickFolder">Choose folder…</button><span class="grow"></span><button type="button" class="btn flat" id="gCancel">Cancel</button><button type="button" class="btn primary" id="detectNext" disabled>Use this installation</button></div>`,
    { onEscape: closeDialog },
  );
  $("#gCancel").onclick = closeDialog;
  $("#pickFolder").onclick = async () => {
    try {
      const picked = await api.chooseGameFolder();
      if (!picked) return;
      S.installs.push(picked);
      S.instSel = S.installs.length - 1;
      renderInstalls();
    } catch (e) {
      $("#detectHint").textContent = String(e);
    }
  };
  $("#detectNext").onclick = async () => {
    const x = S.installs[S.instSel];
    try {
      await api.setGame(x.source, x.exe);
      S.st = await api.launcherState();
      closeDialog();
      render();
    } catch (e) {
      $("#detectHint").textContent = String(e);
    }
  };
  S.installs = await api.gameInstalls().catch(() => []);
  const current = S.installs.findIndex((x) => x.exe.toLowerCase() === S.st.game?.exe.toLowerCase());
  S.instSel = Math.max(0, current);
  renderInstalls();
}
