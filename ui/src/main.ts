import * as api from "./api";
import { checkCrash } from "./crash";
import { $, $$, $opt, esc } from "./dom";
import {
  bindDirect,
  bindToolbar,
  loadList,
  loadSaved,
  onListChanged,
  openTab,
  renderList,
  startProbing,
  takeLink,
} from "./servers";
import { onRedirect, onSession, renderSession } from "./session";
import { renderSettings } from "./settings";
import { bindTitlebar } from "./titlebar";
import { bindTooltips } from "./tooltip";
import { S, setRender, type Screen, type Tab } from "./state";
import { renderUpdates, updateFlag } from "./updates";
import { pendingStep, refreshWizard, renderWizard, STEPS } from "./wizard";

function render(): void {
  // Re-rendered parts lose focus; it goes back to the element with the same id or row.
  const active = document.activeElement as HTMLElement | null;
  const focusId = active?.id;
  const focusRow = active?.closest<HTMLElement>("tr.row")?.dataset.key;
  for (const s of $$(".screen")) s.hidden = s.dataset.screen !== S.screen;
  renderSide();
  if (S.screen === "wizard") renderWizard();
  else {
    renderSession();
    if (S.screen === "list") renderList();
    if (S.screen === "updates") renderUpdates();
    if (S.screen === "settings" && !document.getElementById("setPad")?.contains(document.activeElement))
      renderSettings();
  }
  if (document.activeElement === document.body) {
    const again =
      focusRow !== undefined
        ? $opt(`tr.row[data-key="${CSS.escape(focusRow)}"]`)
        : focusId
          ? document.getElementById(focusId)
          : null;
    again?.focus();
  }
}
setRender(render);

function go(screen: Screen, focusId?: string): void {
  if (screen === "list") {
    openTab(S.tab);
    return;
  }
  S.screen = screen;
  if (screen === "settings") renderSettings();
  render();
  if (focusId) document.getElementById(focusId)?.focus();
}

/* ---------- sidebar: no navigation, nickname or status until setup is finished ---------- */
function renderSide(): void {
  const nav = $("#nav");
  const foot = $("#sideFoot");
  if (S.screen === "wizard") {
    nav.innerHTML = "";
    const n = STEPS.findIndex((s) => s.key === S.wizStep) + 1;
    foot.innerHTML = `<div class="setup-foot">Setup · step ${n} of ${STEPS.length}</div>`;
    return;
  }
  const flag = updateFlag();
  const items: [Tab | Screen, string, string][] = [
    ["servers", "Servers", ""],
    ["favorites", "Favorites", S.saved.favorites.length ? String(S.saved.favorites.length) : ""],
    ["recent", "Recent", S.saved.recent.length ? String(S.saved.recent.length) : ""],
    ["updates", "Updates", flag],
    ["settings", "Settings", ""],
  ];
  const current = S.screen === "list" ? S.tab : S.screen;
  nav.innerHTML = items
    .map(
      ([k, t, c]) =>
        `<button type="button" data-nav="${k}" ${current === k ? 'aria-current="page"' : ""}><span class="node" aria-hidden="true"></span>${t}<span class="count ${k === "updates" && c ? "flag" : ""}">${esc(c)}</span></button>`,
    )
    .join("");
  for (const b of $$("#nav button")) {
    const k = b.dataset.nav!;
    b.onclick = () => (["servers", "favorites", "recent"].includes(k) ? openTab(k as Tab) : go(k as Screen));
  }
  const st = S.st;
  const initial = esc(([...st.nick][0] ?? "?").toUpperCase());
  const client = st.client
    ? `Client ${esc(st.client.version)}`
    : S.update.state === "downloading"
      ? "Client downloading…"
      : "Client not installed";
  const build = st.client?.gameBuilds.join(", ");
  foot.innerHTML = `
    <button class="me" type="button" id="meBtn" data-tip="Change nickname"><span class="avatar" aria-hidden="true">${initial}</span><b>${esc(st.nick)}</b><span class="sr">, change nickname</span></button>
    <div class="ver">${client}${build ? `<br>Game ${esc(build)}` : ""}</div>`;
  $("#meBtn").onclick = () => go("settings", "setNick");
}

/** A finished install changes the installed client; the wizard waits for the documents of the first download. */
async function onUpdate(u: api.UpdateState): Promise<void> {
  const was = S.update.state;
  S.update = u;
  if (u.state === "up_to_date" && was !== "up_to_date") S.st = await api.launcherState();
  if (S.screen === "wizard") refreshWizard();
  render();
}

async function boot(): Promise<void> {
  await bindTitlebar();
  S.st = await api.launcherState();
  // Subscribed before the first read, like the session below: a list that settled meanwhile is read again.
  await api.onServerList(() => void onListChanged());
  await api.onSavedServers(async () => {
    await loadSaved();
    render();
  });
  await loadList();
  await loadSaved();
  const pending = pendingStep();
  if (pending) {
    S.screen = "wizard";
    S.wizStep = pending;
  }
  bindDirect();
  bindTooltips();
  bindToolbar();
  // Subscribed before the snapshot: every change is pushed, so an event that came in meanwhile is at least as new.
  let pushed = false;
  await api.onSession((v) => {
    pushed = true;
    onSession(v);
  });
  const snapshot = await api.sessionView();
  if (!pushed) S.session = snapshot;
  let updatePushed = false;
  await api.onUpdate((u) => {
    updatePushed = true;
    void onUpdate(u);
  });
  const updateSnapshot = await api.updateState();
  if (!updatePushed) S.update = updateSnapshot;
  // An install may have finished between the first state and the subscription.
  S.st = await api.launcherState();
  await api.onLauncherUpdate((s) => {
    S.self = s;
    render();
  });
  S.self = await api.launcherUpdateState();
  await api.onLink(() => void takeLink());
  await api.onRedirect(onRedirect);
  await api.onGameEnded(() => void checkCrash());
  if (S.screen === "list") openTab("servers");
  else render();
  startProbing();
  await takeLink();
  await checkCrash();
}

void boot();
