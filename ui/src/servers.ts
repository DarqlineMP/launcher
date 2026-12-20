// The list screen: the server list (with the built-in servers), Favorites and Recent, the server panel, Direct connect
// and links. Players, ping, mode and compatibility come from each server's own answer to the query.
import * as api from "./api";
import { closeDialog, openDialog } from "./dialog";
import { $, $$, $opt, applyWidths, esc, tip } from "./dom";
import { idLineHtml, idSource } from "./identity";
import { LOCK } from "./password";
import { startJoin } from "./session";
import { addrKey, render, S, type Sort, type Tab } from "./state";

/** The whole list is asked again this often while it is on screen; the selected server more often. */
const PROBE_EVERY_MS = 60_000;
const TICK_MS = 5_000;

interface Row {
  key: string;
  host: string;
  port: number;
  /** The list's name, the one saved with the server, or the server's own report. */
  name: string;
  reported: boolean;
  official: boolean;
  /** The list's language; the server's own report when the list names none or doesn't list the server. */
  language: string;
  listed: boolean;
  probe: api.ProbeAnswer | null | undefined;
}

type Group = "Official" | "Community" | "Incompatible";
/** The on/off filter chips. */
type Toggle = "compat" | "full" | "empty";
const GROUPS: Group[] = ["Official", "Community", "Incompatible"];

/** The display order, fixed when a list is opened or refreshed: numbers change in place, rows don't move under the
 * pointer. A row that isn't in it goes to the end of its group. */
let order: { key: string; group: Group }[] = [];
let lastProbe = 0;
let probing = false;
let queued: { rows: Row[]; resort: boolean } | null = null;
/** What this computer knows about each server's identity, by key: the panel draws from it while it is asked again. */
const ids = new Map<string, api.IdentityLine>();

const addrOf = (s: { host: string; port: number }) => `${s.host}:${s.port}`;
/** A server link as the panel shows it: without the scheme and a bare trailing slash. */
const linkText = (url: string) => url.replace(/^https:\/\//, "").replace(/\/$/, "");
/** `id` lets a redraw give the focus back to the link; it names the server, so the focus never lands on the same link
 * of a server selected in its place. */
const linkLine = (title: string, id: string, url: string) =>
  url
    ? `<dt>${title}</dt><dd><button type="button" class="link srvlink" id="${esc(id)}" data-url="${esc(url)}" data-tip="${esc(url)}">${esc(linkText(url))}</button></dd>`
    : "";
const addrLine = (s: { host: string; port: number }) =>
  `<div class="addrline"><span class="host" data-tip="${esc(addrOf(s))}" data-tip-clip>${esc(s.host)}</span><span class="port">:${s.port}</span></div>`;
const fmtWhen = (ms: number) =>
  new Date(ms).toLocaleString("en-US", { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });

function rowsOf(tab: Tab): Row[] {
  const listed = new Map(S.servers.map((s) => [addrKey(s), s]));
  const fromListed = (s: api.ListedServer): Row => {
    const probe = S.probes.get(addrKey(s));
    return {
      key: addrKey(s),
      host: s.host,
      port: s.port,
      name: s.name,
      reported: false,
      official: s.official,
      language: s.language || (probe?.language ?? ""),
      listed: true,
      probe,
    };
  };
  const fromSaved = (v: api.SavedServer): Row => {
    const known = listed.get(addrKey(v));
    if (known) return fromListed(known);
    const probe = S.probes.get(addrKey(v));
    return {
      key: addrKey(v),
      host: v.host,
      port: v.port,
      name: v.name ?? probe?.name ?? addrOf(v),
      reported: !v.name && !!probe,
      official: false,
      language: probe?.language ?? "",
      listed: false,
      probe,
    };
  };
  if (tab === "favorites") return S.saved.favorites.map(fromSaved);
  if (tab === "recent") return S.saved.recent.map(fromSaved);
  return S.servers.map(fromListed);
}

/** pending: not asked yet; none: no answer; unknown: no client installed to compare with. */
function compat(r: Row): "pending" | "none" | api.ProbeAnswer["compat"] {
  if (r.probe === undefined) return "pending";
  if (r.probe === null) return "none";
  return r.probe.compat;
}
const incompatible = (r: Row) => ["older", "newer"].includes(compat(r));
const groupOf = (r: Row): Group => (r.official ? "Official" : incompatible(r) ? "Incompatible" : "Community");
const isFull = (r: Row) => !!r.probe && r.probe.players >= r.probe.maxPlayers;

/** The first click on a column sorts it its natural way; the next one reverses it. */
const NATURAL: Record<Sort["key"], Sort["dir"]> = { name: "asc", mode: "asc", players: "desc", ping: "asc" };
const COLUMNS: [Sort["key"], string][] = [
  ["name", "Server"],
  ["mode", "Mode"],
  ["players", "Players"],
  ["ping", "Ping"],
];
const sortOf = (): Sort | null => (S.tab === "recent" ? S.recentSort : S.sort);
const byName = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: "base" });

function compareBy(st: Sort, a: Row, b: Row): number {
  const m = st.dir === "asc" ? 1 : -1;
  if (st.key === "players" || st.key === "ping") {
    // A server that didn't answer has neither: last in either direction.
    if (!a.probe || !b.probe) return Number(!a.probe) - Number(!b.probe) || byName(a.name, b.name);
    const c = st.key === "players" ? a.probe.players - b.probe.players : a.probe.pingMs - b.probe.pingMs;
    return c * m || byName(a.name, b.name);
  }
  const c = st.key === "name" ? byName(a.name, b.name) : byName(a.probe?.mode ?? "", b.probe?.mode ?? "");
  return c * m || byName(a.name, b.name);
}

/** Fixes the order of the current tab: by group on Servers, then by the chosen column. Recent without one keeps the
 * order of joining. */
function reorder(): void {
  const rows = rowsOf(S.tab);
  const st = sortOf();
  const grouped = S.tab === "servers";
  if (st)
    rows.sort((a, b) => (grouped ? GROUPS.indexOf(groupOf(a)) - GROUPS.indexOf(groupOf(b)) : 0) || compareBy(st, a, b));
  order = rows.map((r) => ({ key: r.key, group: grouped ? groupOf(r) : "Community" }));
}

/** Next sort for a click on `key`; on Recent the third click returns to the order of joining. */
function nextSort(key: Sort["key"]): Sort | null {
  const st = sortOf();
  if (!st || st.key !== key) return { key, dir: NATURAL[key] };
  if (S.tab === "recent" && st.dir !== NATURAL[key]) return null;
  return { key, dir: st.dir === "asc" ? "desc" : "asc" };
}

function thHtml([key, title]: [Sort["key"], string]): string {
  const st = sortOf();
  const on = st?.key === key;
  const aria = on ? ` aria-sort="${st.dir === "asc" ? "ascending" : "descending"}"` : "";
  return `<th scope="col"${aria}><button type="button" class="sorth" id="sort-${key}" data-sort="${key}">${title}<span class="arrow" aria-hidden="true">${on ? (st.dir === "asc" ? "▲" : "▼") : ""}</span></button></th>`;
}

/* ---------- languages ---------- */
const langsOf = (r: Row) =>
  r.language
    .split(",")
    .map((l) => l.trim())
    .filter(Boolean);
let langMenuHtml = "";

/** Languages of the tab's servers, most servers first; a chosen one stays listed even when no server has it. The menu
 * is rebuilt only when it changed, so a periodic redraw doesn't take the focus out of it. */
function renderLangs(all: Row[]): void {
  const counts = new Map<string, { name: string; n: number }>();
  for (const r of all)
    for (const l of langsOf(r)) {
      const k = l.toLowerCase();
      const e = counts.get(k) ?? { name: l, n: 0 };
      e.n++;
      counts.set(k, e);
    }
  for (const k of S.filters.langs) if (!counts.has(k)) counts.set(k, { name: k[0].toUpperCase() + k.slice(1), n: 0 });
  const opts = [...counts.entries()].sort((a, b) => b[1].n - a[1].n || byName(a[1].name, b[1].name));
  const chosen = S.filters.langs.map((k) => counts.get(k)!.name);
  $("#langLabel").textContent = !chosen.length
    ? "Any language"
    : chosen.length === 1
      ? chosen[0]
      : `${chosen[0]} +${chosen.length - 1}`;
  $("#langBtn").classList.toggle("on", chosen.length > 0);
  const html = opts.length
    ? opts
        .map(
          ([k, e]) =>
            `<label class="check"><input type="checkbox" value="${esc(k)}" ${S.filters.langs.includes(k) ? "checked" : ""}>${esc(e.name)}<span class="n">${e.n}</span></label>`,
        )
        .join("") + (chosen.length ? `<button type="button" class="btn flat" id="langAny">Any language</button>` : "")
    : `<p class="none">No server lists a language.</p>`;
  if (html !== langMenuHtml) {
    langMenuHtml = html;
    $("#langMenu").innerHTML = html;
  }
}

function closeLangs(focusButton = false): void {
  $("#langMenu").hidden = true;
  $("#langBtn").setAttribute("aria-expanded", "false");
  if (focusButton) $("#langBtn").focus();
}

function ordered(rows: Row[]): Row[] {
  const at = new Map(order.map((o, i) => [o.key, i]));
  return [...rows].sort((a, b) => (at.get(a.key) ?? Infinity) - (at.get(b.key) ?? Infinity));
}

/* ---------- asking the servers ---------- */
/** One query runs at a time; what is asked meanwhile waits, merged, and runs right after it. */
async function probe(rows: Row[], resort: boolean): Promise<void> {
  if (!rows.length) return;
  if (probing) {
    const merged = new Map((queued?.rows ?? []).map((r) => [r.key, r]));
    for (const r of rows) merged.set(r.key, r);
    queued = { rows: [...merged.values()], resort: resort || !!queued?.resort };
    return;
  }
  probing = true;
  try {
    for (const p of await api.queryServers(rows)) S.probes.set(addrKey(p), p.answer);
  } finally {
    probing = false;
  }
  if (resort) reorder();
  render();
  const next = queued;
  queued = null;
  if (next) void probe(next.rows, next.resort);
}

/** Asks every server of the tab; `resort` when the list was just opened or refreshed. */
function probeTab(resort: boolean): void {
  lastProbe = Date.now();
  void probe(rowsOf(S.tab), resort);
}

const onScreen = () => document.visibilityState === "visible" && S.screen === "list";

/** While the list is on screen: every server once a minute, the selected one in between. Nothing while minimized. */
export function startProbing(): void {
  setInterval(() => {
    if (!onScreen()) return;
    if (Date.now() - lastProbe >= PROBE_EVERY_MS) probeTab(false);
    else {
      const sel = rowsOf(S.tab).find((r) => r.key === S.sel);
      if (sel) void probe([sel], false);
    }
  }, TICK_MS);
  document.addEventListener("visibilitychange", () => {
    if (onScreen() && Date.now() - lastProbe >= PROBE_EVERY_MS) probeTab(false);
  });
}

/** Opens a tab of the list screen with a fresh order and fresh numbers. */
export function openTab(tab: Tab): void {
  S.screen = "list";
  S.tab = tab;
  reorder();
  render();
  probeTab(true);
}

/** The server list and the saved servers, as Rust has them now. */
export async function loadList(): Promise<void> {
  const view = await api.serverList();
  S.servers = view.servers;
  S.listStatus = view.status;
  S.listExpires = view.expires;
}

export async function loadSaved(): Promise<void> {
  S.saved = await api.savedServers();
}

/** A settled list (fresh, saved or unavailable) is ordered and asked anew. */
export async function onListChanged(): Promise<void> {
  await loadList();
  if (S.listStatus.state !== "loading") {
    // Favorites and Recent take names from the list too, so their order may change with it.
    reorder();
    if (S.tab === "servers") probeTab(true);
  }
  render();
}

/* ---------- the table ---------- */
function isCurrent(r: { host: string; port: number }): boolean {
  const cur = S.session.server;
  return S.session.phase === "playing" && !!cur && addrKey(cur) === addrKey(r);
}

function pingCell(r: Row): string {
  const c = compat(r);
  if (c === "pending") return `<span class="state-txt">…</span>`;
  if (c === "none" || !r.probe) return `<span class="state-txt">No response</span>`;
  if (c === "older") return `<span class="state-txt">Older server</span>`;
  if (c === "newer") return `<span class="state-txt">Update needed</span>`;
  const ms = r.probe.pingMs;
  const n = ms < 60 ? 4 : ms < 100 ? 3 : ms < 160 ? 2 : 1;
  const bars = [1, 2, 3, 4].map((h) => `<i class="h${h}${h <= n ? "" : " o"}"></i>`).join("");
  return `<span class="ping" aria-hidden="true">${bars}</span>${ms} ms`;
}

function rowHtml(r: Row): string {
  const p = r.probe;
  const full = isFull(r);
  const playing = isCurrent(r);
  const players = p
    ? `<span class="pl">${p.players}/${p.maxPlayers}</span>${full ? '<span class="sr"> full</span>' : ""}<span class="bar" aria-hidden="true"><b data-pct="${p.maxPlayers ? Math.min(100, Math.round((100 * p.players) / p.maxPlayers)) : 0}"></b></span>`
    : `<span class="state-txt">—</span>`;
  const mode = p?.mode ?? "";
  return `<tr class="row ${incompatible(r) ? "dim" : ""}" data-key="${esc(r.key)}" aria-selected="${r.key === S.sel}" tabindex="${r.key === S.sel ? 0 : -1}">
    <td class="name" data-tip="${esc(r.name)}" data-tip-clip>${playing ? '<span class="live" aria-hidden="true"></span><span class="sr">Playing now: </span>' : ""}${p?.password ? LOCK : ""}${esc(r.name)}</td>
    <td data-tip="${esc(mode)}" data-tip-clip>${esc(mode)}</td>
    <td class="${full ? "full" : ""}">${players}</td>
    <td>${pingCell(r)}</td></tr>`;
}

function noticeHtml(hiddenIncompat: number): string {
  const st = S.listStatus;
  if (S.tab === "servers" && S.listExpires !== null && S.listExpires * 1000 <= Date.now())
    return `<div class="notice warn" role="status"><span class="grow">${tip("The server list is out of date.", " Its servers are shown, but DarqlineMP can't vouch for their identity until the list is updated.")}</span><button type="button" class="btn ghost" id="retryList">Try again</button></div>`;
  if (S.tab === "servers" && st.state === "saved")
    return `<div class="notice warn" role="status"><span class="grow">${tip(`Couldn't update the server list. Showing the saved list from ${fmtWhen(st.savedAt)}.`, " Player counts come from each server directly.")}</span><button type="button" class="btn ghost" id="retryList">Try again</button></div>`;
  if (S.tab === "servers" && st.state === "unavailable")
    return `<div class="notice warn" role="status"><span class="grow">Couldn't load the server list. Only the servers built into DarqlineMP are shown.</span><button type="button" class="btn ghost" id="retryList">Try again</button></div>`;
  if (S.tab === "servers" && st.state === "loading")
    return `<div class="notice" role="status"><span class="grow">Loading the server list…</span></div>`;
  if (hiddenIncompat)
    return `<div class="notice"><span class="grow">${hiddenIncompat} incompatible ${hiddenIncompat === 1 ? "server is" : "servers are"} hidden.</span><button type="button" class="btn flat" id="showIncompat">Show</button></div>`;
  return "";
}

const TITLES: Record<Tab, string> = { servers: "Servers", favorites: "Favorites", recent: "Recent" };
const EMPTY: Record<Tab, string> = {
  servers: `<b>No servers to show.</b><span>Try again in a few minutes, or connect directly if you know a server's address.</span><button type="button" class="btn ghost" id="emptyRetry">Try again</button>`,
  favorites: `<b>No favorites yet.</b><span>Select a server and choose ☆ next to its name, or add one by its address. Favorites stay on this computer.</span><span class="row-start"><button type="button" class="btn ghost" id="emptyAddFav">Add server</button><button type="button" class="btn ghost" data-tab="servers">Browse servers</button></span>`,
  recent: `<b>No recent servers.</b><span>Servers you join will appear here.</span><button type="button" class="btn ghost" data-tab="servers">Browse servers</button>`,
};

function refreshAll(): void {
  void api.refreshServerList();
  if (S.tab !== "servers") probeTab(true);
}

export function renderList(): void {
  $("#listTitle").textContent = TITLES[S.tab];
  for (const ch of $$<HTMLButtonElement>(".chip[data-filter]")) {
    const on = S.filters[ch.dataset.filter as Toggle];
    ch.setAttribute("aria-pressed", String(on));
    ch.querySelector(".ck")!.textContent = on ? "✓" : "";
  }
  $("#addFav").hidden = S.tab !== "favorites";
  const q = S.q.trim().toLowerCase();
  const all = ordered(rowsOf(S.tab));
  renderLangs(all);
  let hiddenIncompat = 0;
  const vis = all.filter((r) => {
    if (q && !`${r.name} ${r.probe?.mode ?? ""}`.toLowerCase().includes(q)) return false;
    if (S.filters.langs.length && !langsOf(r).some((l) => S.filters.langs.includes(l.toLowerCase()))) return false;
    if (S.filters.compat && incompatible(r)) {
      hiddenIncompat++;
      return false;
    }
    if (S.filters.full && isFull(r)) return false;
    if (S.filters.empty && r.probe && r.probe.players === 0) return false;
    return true;
  });
  $("#notice").innerHTML = noticeHtml(hiddenIncompat);
  const retry = $opt("#retryList");
  if (retry) retry.onclick = refreshAll;
  const show = $opt("#showIncompat");
  if (show)
    show.onclick = () => {
      S.filters.compat = false;
      render();
      $('[data-filter="compat"]').focus();
    };

  const list = $("#list");
  let empty = "";
  if (!all.length) empty = EMPTY[S.tab];
  else if (!vis.length && q)
    empty = `<b>No servers match “${esc(S.q.trim())}”.</b><span>Check the spelling or search by mode.</span><button type="button" class="btn ghost" id="clearQ">Clear search</button>`;
  else if (!vis.length)
    empty = `<b>No servers match your filters.</b><button type="button" class="btn ghost" id="clearF">Clear filters</button>`;
  if (empty) {
    list.innerHTML = `<div class="empty" role="status">${empty}</div>`;
    $("#detail").innerHTML = `<p class="placeholder">Select a server to see its details.</p>`;
    for (const b of $$<HTMLElement>("[data-tab]", list)) b.onclick = () => openTab(b.dataset.tab as Tab);
    const cq = $opt("#clearQ");
    if (cq)
      cq.onclick = () => {
        S.q = "";
        $<HTMLInputElement>("#q").value = "";
        render();
        $("#q").focus();
      };
    const cf = $opt("#clearF");
    if (cf)
      cf.onclick = () => {
        S.filters = { compat: true, full: false, empty: false, langs: [] };
        render();
      };
    const ea = $opt("#emptyAddFav");
    if (ea) ea.onclick = addFavDialog;
    const er = $opt("#emptyRetry");
    if (er) er.onclick = refreshAll;
    return;
  }
  if (!vis.some((r) => r.key === S.sel)) S.sel = vis[0].key;

  let body: string;
  if (S.tab === "servers") {
    const at = new Map(order.map((o) => [o.key, o.group]));
    const groupFor = (r: Row) => at.get(r.key) ?? groupOf(r);
    body = GROUPS.map((g) => [g, vis.filter((r) => groupFor(r) === g)] as const)
      .filter(([, rows]) => rows.length)
      .map(
        ([g, rows]) =>
          `<tr class="grp"><th scope="rowgroup" colspan="4">${g}<span class="n">${rows.length}</span></th></tr>${rows.map(rowHtml).join("")}`,
      )
      .join("");
  } else body = vis.map(rowHtml).join("");
  list.innerHTML = `<table aria-label="${TITLES[S.tab]}"><colgroup><col><col class="c-mode"><col class="c-players"><col class="c-ping"></colgroup>
    <thead><tr>${COLUMNS.map(thHtml).join("")}</tr></thead><tbody>${body}</tbody></table>`;
  applyWidths(list);
  for (const b of $$<HTMLButtonElement>(".sorth", list))
    b.onclick = () => {
      const key = b.dataset.sort as Sort["key"];
      const next = nextSort(key);
      if (S.tab === "recent") S.recentSort = next;
      else if (next) S.sort = next;
      reorder();
      renderList();
      $(`#sort-${key}`).focus();
    };
  const trs = $$<HTMLElement>("tr.row", list);
  trs.forEach((tr, i) => {
    const key = tr.dataset.key!;
    tr.onclick = () => select(key);
    tr.ondblclick = () => playSelected();
    tr.onkeydown = (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const next = trs[Math.min(trs.length - 1, Math.max(0, i + (e.key === "ArrowDown" ? 1 : -1)))];
        select(next.dataset.key!, true);
      } else if (e.key === "Enter") {
        e.preventDefault();
        playSelected();
      }
    };
  });
  renderDetail(vis.find((r) => r.key === S.sel)!);
}

function select(key: string, focus = false): void {
  S.sel = key;
  renderList();
  if (focus) $opt(`tr.row[data-key="${CSS.escape(key)}"]`)?.focus();
  const r = rowsOf(S.tab).find((x) => x.key === key);
  if (r) void probe([r], false);
}

function playSelected(): void {
  const btn = $opt<HTMLButtonElement>("#play");
  if (btn && !btn.disabled) btn.click();
}

/* ---------- the server panel ---------- */
/** Asks Rust what this computer knows about the server; the panel is drawn again only when that changed. */
async function loadIdentity(r: Row): Promise<void> {
  const id = await api.serverIdentity(r);
  const before = ids.get(r.key);
  ids.set(r.key, id);
  if (JSON.stringify(before) !== JSON.stringify(id) && S.sel === r.key) render();
}

const toServer = (r: Row): api.Server => ({ host: r.host, port: r.port, name: r.reported ? null : r.name });
const isFavorite = (r: Row) => S.saved.favorites.some((f) => addrKey(f) === r.key);

function renderDetail(r: Row): void {
  const p = r.probe;
  const c = compat(r);
  const id = ids.get(r.key);
  const changed = p?.identity === "changed";
  const ses = S.session;
  const here = isCurrent(r);
  const elsewhere = ses.phase === "playing" && !here;
  let play = "Play";
  let hint = "";
  let disabled = ses.phase === "launching" || ses.phase === "connecting";
  let call = "";
  if (changed) {
    disabled = true;
    call = `<div class="callout bad"><b>This server's identity has changed.</b> DarqlineMP won't connect until you review the change.<br><button type="button" class="btn ghost" id="revKey">Review the change</button></div>`;
  } else if (c === "older") {
    disabled = true;
    call = `<div class="callout bad"><b>This server uses an older, incompatible version.</b> Ask the server owner to update DarqlineMP.</div>`;
  } else if (c === "newer") {
    disabled = true;
    call = `<div class="callout bad"><b>This server requires a newer DarqlineMP client.</b> Install the update before joining.<br><button type="button" class="btn ghost" id="toUpdates">Open Updates</button></div>`;
  } else if (c === "none") {
    call = `<div class="callout warn"><b>This server didn't respond.</b> It may be offline.</div>`;
    play = "Try to join";
  } else if (id?.status === "previously_listed") {
    call = `<div class="callout warn"><b>This server is no longer in the server list.</b> You can join while its identity matches the saved one.</div>`;
  } else if (isFull(r)) {
    call = `<div class="callout warn"><b>The server is full.</b> A slot may free up by the time the game starts.</div>`;
  }
  if (!disabled) {
    if (here) {
      play = "Playing now";
      disabled = true;
    } else if (elsewhere && ses.server) {
      play = "Switch to this server";
      hint = `Leaves ${esc(ses.server.name ?? addrOf(ses.server))}. The game stays open.`;
    } else if (ses.gameOpen) {
      play = "Join";
      hint = "Connects without restarting the game.";
    } else hint = "Starts the game and connects to this server.";
  }
  const fav = isFavorite(r);
  const pwLine = p?.password
    ? `<dt>Password</dt><dd>${p.passwordRemembered ? `Remembered <button type="button" class="btn ghost" id="pwForget">Forget</button>` : "Needed to join"}</dd>`
    : "";
  const kv = p
    ? `<dt>Players</dt><dd>${p.players} of ${p.maxPlayers}${isFull(r) ? " · full" : ""}</dd><dt>Ping</dt><dd>${p.pingMs} ms</dd>`
    : `<dt>Players</dt><dd>${p === null ? "Unknown" : "…"}</dd><dt>Ping</dt><dd>${p === null ? "Unknown" : "…"}</dd>`;
  const client = S.st.client?.protocol;
  $("#detail").innerHTML = `
    <div class="dhead"><h4>${r.reported ? tip(esc(r.name), " (name as reported by the server)") : esc(r.name)}</h4><button type="button" class="star" id="fav" aria-pressed="${fav}" aria-label="${fav ? "Remove from favorites" : "Add to favorites"}" data-tip="${fav ? "Remove from favorites" : "Add to favorites"}">${fav ? "★" : "☆"}</button></div>
    ${r.official ? '<span class="official">Official server</span>' : ""}
    ${addrLine(r)}
    ${p?.mode ? `<div class="modeline" data-tip="${esc(p.mode)}" data-tip-clip>${esc(p.mode)}</div>` : ""}
    ${id ? idLineHtml(id, changed) : ""}
    <dl class="kv">${kv}${p?.map ? `<dt>Map</dt><dd>${esc(p.map)}</dd>` : ""}${r.language ? `<dt>Language</dt><dd>${esc(r.language)}</dd>` : ""}${changed ? "" : `${linkLine("Website", `lnkSite-${r.key}`, p?.website ?? "")}${linkLine("Discord", `lnkDiscord-${r.key}`, p?.discord ?? "")}`}${pwLine}</dl>
    ${call}
    <details class="tech"><summary>Technical details</summary><div class="tbody">
      <span>Protocol: ${p ? p.protocol : "unknown"}${client ? ` (client ${client})` : ""}</span>
      <span>Identity key: <span class="mono">${esc(id?.fingerprint ?? p?.fingerprint ?? "not known yet")}</span></span>
      <span>Source: ${id ? esc(idSource(id)) : "…"}</span></div></details>
    <div class="actions">
      <button type="button" class="btn primary big" id="play" ${hint ? `data-tip="${hint}"` : ""} ${disabled ? "disabled" : ""}>${play}</button>
    </div>`;
  $("#play").onclick = () => startJoin(toServer(r));
  $("#fav").onclick = async () => {
    try {
      await api.setFavorite(toServer(r), !fav);
    } catch (e) {
      openDialog(
        `<h3 id="dlgTitle">Couldn't change favorites</h3><p class="m0">${esc(String(e))}</p><div class="row-end"><button type="button" class="btn primary" id="fvOk" data-autofocus>Close</button></div>`,
        { onEscape: closeDialog },
      );
      $("#fvOk").onclick = closeDialog;
      return;
    }
    await loadSaved();
    render();
    $opt("#fav")?.focus();
  };
  for (const b of $$<HTMLButtonElement>("#detail .srvlink"))
    b.onclick = async () => {
      try {
        await api.openServerLink(b.dataset.url ?? "");
      } catch (err) {
        openDialog(
          `<h3 id="dlgTitle">Couldn't open the link</h3><p class="m0">${esc(String(err))}</p><div class="row-end"><button type="button" class="btn primary" id="lnOk" data-autofocus>Close</button></div>`,
          { onEscape: closeDialog },
        );
        $("#lnOk").onclick = closeDialog;
      }
    };
  const rk = $opt("#revKey");
  if (rk) rk.onclick = () => startJoin(toServer(r));
  const pf = $opt("#pwForget");
  if (pf)
    pf.onclick = async () => {
      await api.forgetPassword(toServer(r)).catch(() => undefined);
      await probe([r], false); // the panel reads "remembered" from the server's fresh answer
      $opt<HTMLButtonElement>("#play")?.focus();
    };
  const tu = $opt("#toUpdates");
  if (tu) tu.onclick = () => $<HTMLButtonElement>('#nav [data-nav="updates"]').click();
  void loadIdentity(r);
}

/* ---------- toolbar ---------- */
export function bindToolbar(): void {
  const q = $<HTMLInputElement>("#q");
  q.oninput = () => {
    S.q = q.value;
    renderList();
  };
  for (const ch of $$<HTMLButtonElement>(".chip[data-filter]"))
    ch.onclick = () => {
      const k = ch.dataset.filter as Toggle;
      S.filters[k] = !S.filters[k];
      renderList();
    };
  $("#refresh").onclick = refreshAll;
  $("#addFav").onclick = addFavDialog;

  const menu = $("#langMenu");
  $("#langBtn").onclick = () => {
    if (!menu.hidden) return closeLangs();
    menu.hidden = false;
    $("#langBtn").setAttribute("aria-expanded", "true");
    $opt("input", menu)?.focus();
  };
  menu.onchange = (e) => {
    const box = e.target as HTMLInputElement;
    const v = box.value;
    S.filters.langs = box.checked ? [...S.filters.langs, v] : S.filters.langs.filter((k) => k !== v);
    renderList();
    $$<HTMLInputElement>("input", menu)
      .find((i) => i.value === v)
      ?.focus();
  };
  menu.onclick = (e) => {
    if ((e.target as HTMLElement).id !== "langAny") return;
    S.filters.langs = [];
    renderList();
    closeLangs(true);
  };
  $("#langF").onkeydown = (e) => {
    if (e.key === "Escape" && !menu.hidden) {
      e.stopPropagation();
      closeLangs(true);
    }
  };
  document.addEventListener("mousedown", (e) => {
    if (!menu.hidden && !$("#langF").contains(e.target as Node)) closeLangs();
  });
}

/* ---------- Add server to Favorites ---------- */
/** A server by its address: nothing about it is trusted yet, its identity is confirmed on the first join. */
function addFavDialog(): void {
  openDialog(
    `<h3 id="dlgTitle">Add a server to Favorites</h3>
    <div class="sub">Favorites stay on this computer</div>
    <div class="addsrv">
      <label for="favAddr">Server address</label>
      <input class="input mono" id="favAddr" placeholder="host:port" spellcheck="false" autocomplete="off" aria-describedby="favErr" data-autofocus>
      <span class="addr-err" id="favErr" aria-live="polite"></span>
    </div>
    <p class="foot-hint m0">DarqlineMP asks the server for its name and players. You'll confirm its identity the first time you join.</p>
    <div class="row-end"><button type="button" class="btn flat" id="faCancel">Cancel</button><button type="button" class="btn primary" id="faOk">Add</button></div>`,
    { onEscape: closeDialog },
  );
  const input = $<HTMLInputElement>("#favAddr");
  const err = (text: string) => {
    $("#favErr").textContent = text;
    input.setAttribute("aria-invalid", text ? "true" : "false");
  };
  input.oninput = async () => {
    if (input.getAttribute("aria-invalid") === "true" && (await api.parseAddress(input.value))) err("");
  };
  input.onkeydown = (e) => {
    if (e.key === "Enter") $("#faOk").click();
  };
  $("#faCancel").onclick = closeDialog;
  $("#faOk").onclick = async () => {
    const addr = await api.parseAddress(input.value);
    if (!addr) {
      err("✕ Enter an address as host:port using a port from 1 to 65535.");
      input.focus();
      return;
    }
    if (S.saved.favorites.some((f) => addrKey(f) === addrKey(addr))) {
      err("✕ This server is already in Favorites.");
      input.focus();
      return;
    }
    try {
      await api.setFavorite(named(addr), true);
    } catch (e) {
      err(`✕ Couldn't add the server: ${String(e)}.`);
      input.focus();
      return;
    }
    await loadSaved();
    closeDialog();
    S.sel = addrKey(addr);
    openTab("favorites");
  };
}

/* ---------- Direct connect ---------- */
function addrError(show: boolean): void {
  $("#addr").setAttribute("aria-invalid", show ? "true" : "false");
  $("#addrErr").textContent = show ? "✕ Enter an address as host:port using a port from 1 to 65535." : "";
}

export function bindDirect(): void {
  const input = $<HTMLInputElement>("#addr");
  input.oninput = async () => {
    if (input.getAttribute("aria-invalid") === "true" && (await api.parseAddress(input.value))) addrError(false);
  };
  $("#addrGo").onclick = async () => {
    const addr = await api.parseAddress(input.value);
    if (!addr) {
      addrError(true);
      input.focus();
      return;
    }
    addrError(false);
    startJoin(named(addr));
  };
  input.onkeydown = (e) => {
    if (e.key === "Enter") $("#addrGo").click();
  };
}

/** A typed or linked address under the name the list knows it by, if any. */
function named(addr: api.ServerAddr): api.Server {
  const known = S.servers.find((s) => addrKey(s) === addrKey(addr));
  return { host: addr.host, port: addr.port, name: known ? known.name : null };
}

/* ---------- darqline:// links: never joined silently ---------- */
/** Offers the pending link, if any. During first-run setup it stays pending until the wizard ends. Nothing reaches
 * the network before the player confirms: not even a DNS lookup or a query of a server this computer doesn't know. */
export async function takeLink(): Promise<void> {
  if (S.screen === "wizard") return;
  const addr = await api.takeLink();
  if (!addr) return;
  const server = named(addr);
  const id = await api.serverIdentity(server);
  const label = esc(server.name ?? addrOf(server));
  openDialog(
    `<h3 id="dlgTitle">Join ${label}?</h3><div class="sub">Opened from a link</div>
    ${idLineHtml(id)}
    <dl class="kv"><dt>Address</dt><dd class="mono">${esc(addrOf(server))}</dd></dl>
    <div class="row-end"><button type="button" class="btn flat" id="lkCancel">Cancel</button><button type="button" class="btn primary" id="lkJoin" data-autofocus>Join</button></div>`,
    { onEscape: closeDialog },
  );
  $("#lkCancel").onclick = closeDialog;
  $("#lkJoin").onclick = () => {
    closeDialog();
    startJoin(server, "link");
  };
}
