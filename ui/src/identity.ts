// Server identity on the page: the line in the server panel and the dialogs Play leads to when the server isn't one
// this computer can join without asking.
import * as api from "./api";
import { closeDialog, openDialog } from "./dialog";
import { $, $opt, esc, tip } from "./dom";
import { startJoin } from "./session";
import { render, S, serverLabel } from "./state";

/** Where a join came from: the list or Direct connect, a `darqline://` link, or a move the server offered in the game. */
export type Source = "list" | "link" | "move";

const fmtDate = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
const addrOf = (s: api.ServerAddr) => `${s.host}:${s.port}`;
const SOURCE_NOTES: Record<Source, string> = {
  list: "",
  link: "Opened from a link · ",
  move: "Sent by the server you were playing on · ",
};
const fromSource = (source: Source) => SOURCE_NOTES[source];

const line = (cls: string, ic: string, text: string, more = "") =>
  `<div class="idline ${cls}"><span class="ic" aria-hidden="true">${ic}</span>${more ? tip(text, more) : `<span>${text}</span>`}</div>`;

/** `changed`: the server's last answer carried another key than the expected one. */
export function idLineHtml(id: api.IdentityLine, changed = false): string {
  if (changed) {
    if (id.status === "builtin" || id.status === "list")
      return line("bad", "✕", "Identity changed", ": it doesn't match the DarqlineMP server list");
    if (id.status === "previously_listed")
      return line("bad", "✕", "Identity changed", " since the DarqlineMP server list verified it");
    return line("bad", "✕", "Identity changed", ` since this computer remembered it on ${fmtDate(id.since ?? 0)}`);
  }
  switch (id.status) {
    case "builtin":
      return line("ok", "✓", "Verified", " by DarqlineMP: its identity key is built into the launcher");
    case "list":
      return line("ok", "✓", "Verified", " by the DarqlineMP server list: its identity key is in the signed list");
    case "remembered":
      return line("ok", "✓", "Remembered", ` since ${fmtDate(id.since ?? 0)}: this computer saved its identity key`);
    case "previously_listed":
      return line(
        "warn",
        "!",
        "Previously verified",
        ": no longer in the DarqlineMP server list. Its identity matches the one saved while it was listed",
      );
    case "broken":
      return line("bad", "✕", "Saved server identities can't be read");
    default:
      return line("muted", "○", "Not remembered", ": you'll be asked to trust it before connecting");
  }
}

const SOURCES: Record<api.IdentityLine["status"], string> = {
  builtin: "built into DarqlineMP",
  list: "DarqlineMP server list",
  previously_listed: "the server list while it was listed, kept on this computer",
  remembered: "this computer",
  unknown: "not known yet",
  broken: "this computer (can't be read)",
};

/** Where the expected key comes from, for Technical details. */
export const idSource = (id: api.IdentityLine) => SOURCES[id.status];

/** What Play said instead of starting. */
export function showOutcome(server: api.Server, o: api.PlayOutcome, source: Source): void {
  switch (o.kind) {
    case "ask":
      return askDialog(server, o, source);
    case "changed":
      return changedDialog(server, o, source);
    case "rotated":
      return rotatedDialog(server, o, source);
    case "no_answer":
      return simple(
        `Couldn't reach ${server.name ? esc(server.name) : "the server"}`,
        "The server didn't answer. It may be offline, or the address may be wrong. DarqlineMP can't verify a new server until it responds.",
        `<button type="button" class="btn flat" id="oClose">Close</button><button type="button" class="btn primary" id="oRetry" data-autofocus>Try again</button>`,
        server,
        source,
      );
    case "listed_elsewhere": {
      const home: api.Server = {
        host: o.host,
        port: o.port,
        name: S.servers.find((s) => s.host === o.host && s.port === o.port)?.name ?? null,
      };
      return simple(
        "This server is listed at a different address",
        `This address answers with the identity of ${serverLabel(home)}, which is listed at ${addrOf(home)}. Join it there: another address may pass your connection through someone else.`,
        `<button type="button" class="btn flat" id="oClose">Cancel</button><button type="button" class="btn primary" id="oHome" data-autofocus>Join ${esc(addrOf(home))}</button>`,
        server,
        source,
        "",
        home,
      );
    }
    case "incompatible":
      return o.serverNewer
        ? simple(
            "This server needs a newer DarqlineMP",
            "Update DarqlineMP, then join again. Updates shows what is waiting.",
            `<button type="button" class="btn flat" id="oClose">Close</button><button type="button" class="btn primary" id="oUpdates" data-autofocus>Open Updates</button>`,
            server,
            source,
          )
        : simple(
            "This server runs an older DarqlineMP",
            "It can't accept this version until its owner updates the server.",
            `<button type="button" class="btn primary" id="oClose" data-autofocus>Close</button>`,
            server,
            source,
          );
    case "store_broken":
      return simple(
        "Saved server identities can't be read",
        "DarqlineMP won't join servers outside its list until the file is fixed or removed. Removing it makes every remembered server new again.",
        `<button type="button" class="btn primary" id="oClose" data-autofocus>Close</button>`,
        server,
        source,
        o.detail,
      );
    case "started":
      return;
  }
}

function simple(
  title: string,
  text: string,
  buttons: string,
  server: api.Server,
  source: Source,
  detail = "",
  home: api.Server | null = null,
): void {
  const tech = detail
    ? `<details class="tech"><summary>Technical details</summary><div class="tbody"><span class="mono">${esc(detail)}</span></div></details>`
    : "";
  openDialog(
    `<h3 id="dlgTitle">${title}</h3><div class="sub">${fromSource(source)}<span class="mono">${esc(addrOf(server))}</span></div>
    <div class="reason" role="alert"><span>${esc(text)}</span></div>${tech}
    <div class="row-end">${buttons}</div>`,
    { alert: true, onEscape: closeDialog },
  );
  $("#oClose").onclick = closeDialog;
  const retry = $opt("#oRetry");
  if (retry)
    retry.onclick = () => {
      closeDialog();
      startJoin(server, source);
    };
  const go = $opt("#oHome");
  if (go && home)
    go.onclick = () => {
      closeDialog();
      startJoin(home, source);
    };
  const updates = $opt("#oUpdates");
  if (updates)
    updates.onclick = () => {
      closeDialog();
      S.screen = "updates";
      render();
    };
}

function askDialog(server: api.Server, o: Extract<api.PlayOutcome, { kind: "ask" }>, source: Source): void {
  const mode = o.mode ? `<dt>Mode</dt><dd>${esc(o.mode)}</dd>` : "";
  openDialog(
    `<h3 id="dlgTitle">Connect to a new server?</h3>
    <div class="sub">${fromSource(source)}You haven't joined this server before</div>
    <dl class="kv"><dt>Name</dt><dd>${esc(o.name)} <span class="state-txt">(as reported by the server)</span></dd>
      <dt>Address</dt><dd class="mono">${esc(addrOf(server))}</dd>${mode}
      <dt>Players</dt><dd>${o.players} of ${o.maxPlayers} · ${o.pingMs} ms</dd></dl>
    <div class="callout">This server isn't in the DarqlineMP list. If you continue, DarqlineMP will remember its identity and warn you if it ever changes. Only join servers you trust.</div>
    <details class="tech"><summary>Technical details</summary><div class="tbody"><span>Identity key: <span class="mono">${esc(o.fingerprint)}</span></span><span>Trust on first use: the key is saved on this computer.</span></div></details>
    <p class="dlg-err" id="askErr" role="alert"></p>
    <div class="row-end"><button type="button" class="btn flat" id="nsCancel" data-autofocus>Cancel</button><button type="button" class="btn primary" id="nsOk">Remember and connect</button></div>`,
    { onEscape: closeDialog },
  );
  $("#nsCancel").onclick = closeDialog;
  $("#nsOk").onclick = async () => {
    try {
      await api.rememberServer(server, o.key);
    } catch (e) {
      $("#askErr").textContent = `✕ ${String(e)}`;
      return;
    }
    closeDialog();
    // Joined under the name the player chose it by; a typed address keeps no name.
    startJoin(server, source);
  };
}

function changedDialog(server: api.Server, o: Extract<api.PlayOutcome, { kind: "changed" }>, source: Source): void {
  const why = o.listed
    ? "The key this server presents doesn't match the one DarqlineMP vouches for. Another server may be pretending to be it."
    : o.previouslyListed
      ? `While this server was in the DarqlineMP server list, it had a different identity (saved ${fmtDate(o.since ?? 0)}). It has left the list since, so nobody can confirm this change now.`
      : `When you last joined on ${fmtDate(o.since ?? 0)}, this server had a different identity. The server may have been reinstalled or moved, or another server may be pretending to be it.`;
  const tech = o.listed
    ? `<span>Key from DarqlineMP: <span class="mono">${esc(o.expected)}</span></span><span>Key the server presents: <span class="mono">${esc(o.presented)}</span></span>
       <span>This key can't be changed on this computer.</span>`
    : `<span>Remembered key: <span class="mono">${esc(o.expected)}</span></span><span>Key now: <span class="mono">${esc(o.presented)}</span></span>
       <span><button type="button" class="btn danger" id="forgetKey">Forget remembered identity…</button></span>`;
  openDialog(
    `<h3 id="dlgTitle">This server's identity has changed</h3>
    <div class="sub">${fromSource(source)}${esc(serverLabel(server))} · <span class="mono">${esc(addrOf(server))}</span></div>
    <div class="reason"><b>DarqlineMP won't connect to this server.</b><span>${why}</span></div>
    <p class="foot-hint m0">${o.listed ? "If you run this server, check that it still has its identity key file." : "If you know the owner, ask whether they changed the server."}</p>
    <details class="tech"><summary>Technical details</summary><div class="tbody">${tech}</div></details>
    <div class="row-end"><button type="button" class="btn primary" id="kcClose" data-autofocus>Close</button></div>`,
    { alert: true, onEscape: closeDialog },
  );
  $("#kcClose").onclick = closeDialog;
  const forget = $opt("#forgetKey");
  if (forget) forget.onclick = () => forgetConfirm(server, o, source);
}

function rotatedDialog(server: api.Server, o: Extract<api.PlayOutcome, { kind: "rotated" }>, source: Source): void {
  openDialog(
    `<h3 id="dlgTitle">This server moved to a new identity key</h3>
    <div class="sub">${fromSource(source)}${esc(serverLabel(server))} · <span class="mono">${esc(addrOf(server))}</span></div>
    <div class="callout">The identity DarqlineMP remembered for this server (saved ${fmtDate(o.since ?? 0)}) signed the move to a new key, so the change comes from whoever held the old key. If you accept, DarqlineMP remembers the new key from now on.</div>
    <p class="foot-hint m0">${o.previouslyListed ? "This server has left the DarqlineMP server list, so the list can't confirm the move. " : ""}Accept only if you expect the owner to have changed the key; if the old key was stolen, the thief could have signed this too.</p>
    <details class="tech"><summary>Technical details</summary><div class="tbody"><span>Remembered key: <span class="mono">${esc(o.expected)}</span></span><span>New key: <span class="mono">${esc(o.presented)}</span></span><span>Key rotation: the remembered key signed the hand-over.</span></div></details>
    <p class="dlg-err" id="rotErr" role="alert"></p>
    <div class="row-end"><button type="button" class="btn flat" id="rotCancel" data-autofocus>Cancel</button><button type="button" class="btn primary" id="rotOk">Accept the new key and connect</button></div>`,
    { alert: true, onEscape: closeDialog },
  );
  $("#rotCancel").onclick = closeDialog;
  $("#rotOk").onclick = async () => {
    try {
      await api.acceptRotation(server, o.key);
    } catch (e) {
      $("#rotErr").textContent = `✕ ${String(e)}`;
      return;
    }
    closeDialog();
    startJoin(server, source);
  };
}

function forgetConfirm(server: api.Server, o: Extract<api.PlayOutcome, { kind: "changed" }>, source: Source): void {
  const back = () => changedDialog(server, o, source);
  openDialog(
    `<h3 id="dlgTitle">Forget this server's identity?</h3>
    <dl class="kv"><dt>Server</dt><dd>${esc(serverLabel(server))}</dd><dt>Address</dt><dd class="mono">${esc(addrOf(server))}</dd>
      <dt>Remembered</dt><dd class="mono">${esc(o.expected)}</dd><dt>Now</dt><dd class="mono">${esc(o.presented)}</dd></dl>
    ${
      o.previouslyListed
        ? `<div class="reason warn"><b>Nobody can confirm this change now.</b><span>The identity was saved while the server list vouched for this server. Once you forget it, that is lost for good: the next time you join, it's treated as a new server and you'll be asked whether to trust it.</span></div>`
        : `<div class="reason warn"><b>Do this only if the server owner confirmed the change.</b><span>DarqlineMP will stop recognizing this server. The next time you join, it's treated as a new server and you'll be asked whether to trust it.</span></div>`
    }
    <p class="dlg-err" id="fgErr" role="alert"></p>
    <div class="row-end"><button type="button" class="btn flat" id="fgBack" data-autofocus>Cancel</button><button type="button" class="btn danger" id="fgOk">Forget identity</button></div>`,
    { alert: true, onEscape: back },
  );
  $("#fgBack").onclick = back;
  $("#fgOk").onclick = async () => {
    try {
      await api.forgetServer(server);
    } catch (e) {
      $("#fgErr").textContent = `✕ ${String(e)}`;
      return;
    }
    closeDialog();
    render();
  };
}
