// The window's own title bar and what its close button asks the first time (tray.rs closes the window as chosen).
import { getCurrentWindow } from "@tauri-apps/api/window";
import * as api from "./api";
import { closeDialog, dialogOpen, openDialog } from "./dialog";
import { $ } from "./dom";
import { S } from "./state";

const MAX =
  '<svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true"><rect x=".5" y=".5" width="9" height="9"/></svg>';
const RESTORE =
  '<svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true"><path d="M2.5 2.5V.5h7v7h-2"/><rect x=".5" y="2.5" width="7" height="7"/></svg>';

export async function bindTitlebar(): Promise<void> {
  const win = getCurrentWindow();
  $("#wcMin").onclick = () => void win.minimize();
  $("#wcMax").onclick = () => void win.toggleMaximize();
  $("#wcClose").onclick = () => void win.close();
  // From the window, not the click: a double click on the bar and Win+Up change it too.
  const sync = async () => {
    const max = await win.isMaximized();
    const button = $("#wcMax");
    button.innerHTML = max ? RESTORE : MAX;
    button.setAttribute("aria-label", max ? "Restore" : "Maximize");
  };
  await win.onResized(() => void sync());
  await sync();
  await api.onCloseAsked(closeQuestion);
}

function closeQuestion(): void {
  if (document.getElementById("fcKeep")) return;
  // Another dialog would lose what the player typed: the window goes to the notification area, as by default, and the
  // question waits for the next close.
  if (dialogOpen()) {
    void getCurrentWindow().hide();
    return;
  }
  openDialog(
    `<h3 id="dlgTitle">Keep DarqlineMP running?</h3>
    <div class="reason info"><b>Closing the window can leave DarqlineMP in the notification area, next to the clock.</b><span>It then keeps the game session, links from websites and update checks working. Open it from its icon there; quit from the icon's menu. You can change this later in Settings.</span></div>
    <p class="addr-err m0" id="fcErr" role="alert"></p>
    <div class="row-end"><button type="button" class="btn flat" id="fcQuit">Quit DarqlineMP</button><button type="button" class="btn primary" id="fcKeep" data-autofocus>Keep running</button></div>`,
    { onEscape: closeDialog },
  );
  const choose = async (keep: boolean) => {
    try {
      await api.setCloseToTray(keep);
    } catch (e) {
      $("#fcErr").textContent = `Couldn't save the choice: ${String(e)}`;
      return;
    }
    // Unset before boot's first read: a choice made that early shows right anyway, unset reads as on and off quits.
    if (S.st) S.st.closeToTray = keep;
    closeDialog();
    await getCurrentWindow().close();
  };
  $("#fcQuit").onclick = () => void choose(false);
  $("#fcKeep").onclick = () => void choose(true);
}
