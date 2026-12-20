// Hand-written mirrors of the Rust commands (src-tauri/src/commands.rs) and the `session` (session.rs), `update`
// (update.rs), `launcher_update` (selfupdate.rs), `server_list` (server_list.rs) and `saved_servers` events.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface ClientInfo {
  version: string;
  protocol: number;
  licenseVersion: string;
  privacyVersion: string;
  gameBuilds: string[];
}

export type InstallSource = "steam" | "rgl" | "epic" | "folder";

/** What the player calls each source of an installation. */
export const SOURCE_NAMES: Record<InstallSource, string> = {
  steam: "Steam",
  rgl: "Rockstar Games Launcher",
  epic: "Epic Games Store",
  folder: "Chosen folder",
};

export interface Install {
  source: InstallSource;
  exe: string;
}

export interface LauncherState {
  launcherVersion: string;
  /** The release channel and where its updates come from. */
  channel: string;
  updatesUrl: string;
  nick: string;
  client: ClientInfo | null;
  clientError: string | null;
  licenseAccepted: boolean;
  privacyAcknowledged: boolean;
  game: Install | null;
  /** What closing the window does; null until the player chose (the first close asks). */
  closeToTray: boolean | null;
  /** Crash reports can be sent: the player acknowledged a Privacy Notice that describes it. */
  reportsAvailable: boolean;
  /** Crash reports are sent without asking, never with the memory dump. */
  sendReports: boolean;
  /** Created by the first report sent; null before that or after Reset. */
  installationId: string | null;
  /** The Discord status names the server and its mode. */
  discordServer: boolean;
}

export type NickError = "empty" | "invisible" | "edge_space" | "spacing" | "too_short" | "too_long" | "too_many_bytes";

export interface NickCheck {
  /** Unicode scalar values, as the server counts them. */
  chars: number;
  max: number;
  errors: NickError[];
}

export interface ServerAddr {
  host: string;
  port: number;
}

export interface Doc {
  version: string;
  text: string;
}

export interface Documents {
  license: Doc;
  privacy: Doc;
}

export interface InstallStatus extends Install {
  build: string | null;
  sha256: string;
}

export interface ListedServer {
  name: string;
  host: string;
  port: number;
  official: boolean;
  language: string;
  /** Where its key comes from; null for a server remembered on first join. */
  keySource: "builtin" | "list" | null;
}

export type ListStatus =
  | { state: "loading" | "fresh" }
  | { state: "saved"; savedAt: number; error: string }
  | { state: "unavailable"; error: string };

export interface ListView {
  status: ListStatus;
  /** Unix seconds the list stops vouching for its keys; null without a list. */
  expires: number | null;
  servers: ListedServer[];
}

export interface ProbeAnswer {
  name: string;
  mode: string;
  players: number;
  maxPlayers: number;
  pingMs: number;
  protocol: number;
  compat: "ok" | "older" | "newer" | "unknown";
  identity: "ok" | "changed" | "new" | "broken";
  fingerprint: string;
  /** Joining needs the server password. */
  password: boolean;
  /** A password is remembered for this server's key. */
  passwordRemembered: boolean;
  /** The server's own listing fields, empty when unset. The links are checked, and only they open. */
  map: string;
  language: string;
  website: string;
  discord: string;
}

export interface Probe {
  host: string;
  port: number;
  answer: ProbeAnswer | null;
}

export interface SavedServer {
  host: string;
  port: number;
  name: string | null;
  /** Unix seconds it was starred or last joined. */
  at: number;
}

/** A session that ended abnormally (docs/crash-reports.md); texts come from files on disk. */
export interface CrashView {
  kind: "crash" | "hang" | "none";
  /** The launcher saw the game end, rather than finding it later. */
  live: boolean;
  server: string | null;
  /** Unix seconds. */
  time: number;
  sessionSeconds: number | null;
  exception: string | null;
  module: string | null;
  offset: string | null;
  client: string;
  protocol: number | null;
  windows: string | null;
  report: string | null;
  log: string;
  /** The report folder holds a dump / the end of the log; for `none`, the session log exists. */
  dumpSaved: boolean;
  logSaved: boolean;
  earlier: number;
  /** The report that can be sent, exactly as it would go; null when sending isn't possible. */
  outgoing: OutgoingReport | null;
}

/** A crash report before it is sent (docs/crash-reports.md §Sending). */
export interface OutgoingReport {
  token: number;
  /** The report's fields as JSON, without the log. */
  report: string;
  /** The cleaned end of the log. */
  log: string | null;
  dump: { name: string; size: number; tooLarge: boolean } | null;
  /** The player chose to have reports sent without asking. */
  auto: boolean;
}

export interface SavedServers {
  favorites: SavedServer[];
  recent: SavedServer[];
}

export interface Server {
  host: string;
  port: number;
  name: string | null;
}

/** What Play did; anything but `started` leaves the session as it was. */
export type PlayOutcome =
  | { kind: "started" | "no_answer" }
  | {
      kind: "ask";
      name: string;
      mode: string;
      players: number;
      maxPlayers: number;
      pingMs: number;
      key: string;
      fingerprint: string;
    }
  | {
      kind: "changed";
      listed: boolean;
      previouslyListed: boolean;
      since: number | null;
      expected: string;
      presented: string;
    }
  | {
      kind: "rotated";
      previouslyListed: boolean;
      since: number | null;
      expected: string;
      presented: string;
      key: string;
    }
  | { kind: "listed_elsewhere"; host: string; port: number }
  | { kind: "incompatible"; serverNewer: boolean }
  | { kind: "store_broken"; detail: string }
  /** The server needs a password and none is remembered: Play again with one. */
  | { kind: "password"; name: string | null };

export interface IdentityLine {
  status: "builtin" | "list" | "remembered" | "previously_listed" | "unknown" | "broken";
  /** Unix seconds a remembered key was saved. */
  since: number | null;
  fingerprint: string | null;
}

export type Phase = "idle" | "launching" | "open" | "connecting" | "playing" | "rejected" | "failed";

export interface SessionView {
  phase: Phase;
  stage: number;
  /** While connecting: the server is busy and the join waits for its turn, at most this many joins before it. */
  queueAhead: number | null;
  server: Server | null;
  nick: string;
  problem: { kind: string; detail: string } | null;
  /** `banSeconds`: a ban's time left, or the wait before the next password (`password_attempts`). `remembered`: a
   * remembered password was refused and forgotten. */
  reject: { reason: string; text: string; banSeconds: number; remembered: boolean } | null;
  ended: { reason: string; text: string } | null;
  connectedAt: number | null;
  details: {
    files: number | null;
    gameBuild: string | null;
    pid: number | null;
    clientVersion: string | null;
    protocol: number | null;
  };
  gameOpen: boolean;
  /** While starting: the copy that was started exited, and its store is expected to start it again. */
  handoff: boolean;
}

export type UpdateError =
  | { kind: "network" | "signature" | "file" | "disk" | "access"; detail: string }
  | { kind: "game_running" };

export type UpdateState =
  | { state: "idle" | "checking" }
  | { state: "up_to_date"; checkedAt: number }
  | { state: "downloading"; version: string; done: number; total: number; documents: boolean }
  | { state: "license" | "declined"; version: string; license: string }
  | { state: "installing"; version: string }
  | { state: "failed"; version: string | null; error: UpdateError };

export type LauncherUpdate =
  | { state: "off" | "checking" | "up_to_date" }
  | { state: "installing" | "postponed"; version: string }
  | { state: "failed"; detail: string };

export const launcherState = () => invoke<LauncherState>("launcher_state");
export const checkNick = (nick: string) => invoke<NickCheck>("check_nick", { nick });
export const setNick = (nick: string) => invoke<void>("set_nick", { nick });
export const setCloseToTray = (on: boolean) => invoke<void>("set_close_to_tray", { on });
export const setDiscordServer = (on: boolean) => invoke<void>("set_discord_server", { on });
export const parseAddress = (text: string) => invoke<ServerAddr | null>("parse_address", { text });
export const takeLink = () => invoke<ServerAddr | null>("take_link");
/** `update`: the documents of the version waiting to be installed, not of the installed one. */
export const documents = (update = false) => invoke<Documents>("documents", { update });
export const acceptDocuments = (license: string, privacy: string, update = false) =>
  invoke<void>("accept_documents", { license, privacy, update });
export const saveDocument = (which: "license" | "privacy", update = false) =>
  invoke<boolean>("save_document", { which, update });
export const gameInstalls = () => invoke<InstallStatus[]>("game_installs");
export const chooseGameFolder = () => invoke<InstallStatus | null>("choose_game_folder");
export const setGame = (source: InstallSource, exe: string) => invoke<void>("set_game", { source, exe });
export const serverList = () => invoke<ListView>("server_list");
export const refreshServerList = () => invoke<void>("refresh_server_list");
export const queryServers = (servers: ServerAddr[]) =>
  invoke<Probe[]>("query_servers", { servers: servers.map((s) => ({ host: s.host, port: s.port })) });
export const savedServers = () => invoke<SavedServers>("saved_servers");
export const openServerLink = (url: string) => invoke<void>("open_server_link", { url });
export const setFavorite = (s: Server, on: boolean) =>
  invoke<void>("set_favorite", { host: s.host, port: s.port, name: s.name, on });

export const updateState = () => invoke<UpdateState>("update_state");
export const checkUpdates = () => invoke<void>("check_updates");
export const declineUpdate = () => invoke<void>("decline_update");
export const repairClient = () => invoke<void>("repair_client");
export const launcherUpdateState = () => invoke<LauncherUpdate>("launcher_update_state");

export const sessionView = () => invoke<SessionView>("session_view");
/** `pw`: a typed server password, after `password` or a refusal of the last one. */
export const play = (s: Server, pw?: { password: string; remember: boolean }) =>
  invoke<PlayOutcome>("play", {
    host: s.host,
    port: s.port,
    name: s.name,
    password: pw?.password ?? null,
    remember: pw?.remember ?? false,
  });
/** `play` from the dialogs of a move the server offered in the game: only while the game is still where it came from. */
export const playMove = (s: Server, pw?: { password: string; remember: boolean }) =>
  invoke<PlayOutcome>("play_move", {
    host: s.host,
    port: s.port,
    name: s.name,
    password: pw?.password ?? null,
    remember: pw?.remember ?? false,
  });
export const retryPassword = (password: string, remember: boolean) =>
  invoke<void>("retry_password", { password, remember });
export const forgetPassword = (s: ServerAddr) => invoke<void>("forget_password", { host: s.host, port: s.port });
export const serverIdentity = (s: ServerAddr) =>
  invoke<IdentityLine>("server_identity", { host: s.host, port: s.port });
export const rememberServer = (s: ServerAddr, key: string) =>
  invoke<void>("remember_server", { host: s.host, port: s.port, key });
export const acceptRotation = (s: ServerAddr, key: string) =>
  invoke<void>("accept_rotation", { host: s.host, port: s.port, key });
export const forgetServer = (s: ServerAddr) => invoke<void>("forget_server", { host: s.host, port: s.port });
export const retryNick = (nick: string) => invoke<void>("retry_nick", { nick });
export const leaveServer = () => invoke<void>("leave_server");
export const cancelJoin = () => invoke<void>("cancel_join");
export const dismissProblem = () => invoke<void>("dismiss_problem");
export const closeGame = () => invoke<void>("close_game");
export const closePlainGame = () => invoke<void>("close_plain_game");
/** The newest session that ended abnormally since the last call; each one is returned once. */
export const takeCrash = () => invoke<CrashView | null>("take_crash");
/** Sends the report shown as `token`; `dump` adds the memory dump, `always` sends future reports without asking. */
export const sendCrashReport = (token: number, dump: boolean, always: boolean) =>
  invoke<void>("send_crash_report", { token, dump, always });
/** Off withdraws consent to sending reports without asking. */
export const setSendReports = (on: boolean) => invoke<void>("set_send_reports", { on });
export const resetInstallationId = () => invoke<void>("reset_installation_id");
/** `report`: one report folder in `Crashes`. */
export const openFolder = (kind: "crashes" | "logs", report: string | null = null) =>
  invoke<void>("open_folder", { kind, report });

/** Fires when a `darqline://` link arrives; the link itself is fetched with `takeLink`. */
export const onLink = (handler: () => void): Promise<UnlistenFn> => listen("link", handler);
/** A move to another server the player agreed to in the game, when its Play needs them: the outcome, or why it failed. */
export type RedirectView = { server: Server; outcome: PlayOutcome | null; problem: string | null };
export const onRedirect = (handler: (v: RedirectView) => void): Promise<UnlistenFn> =>
  listen<RedirectView>("redirect", (e) => handler(e.payload));
/** The window's close button before the player chose what it does. */
export const onCloseAsked = (handler: () => void): Promise<UnlistenFn> => listen("close_asked", handler);
export const onSession = (handler: (v: SessionView) => void): Promise<UnlistenFn> =>
  listen<SessionView>("session", (e) => handler(e.payload));
export const onUpdate = (handler: (v: UpdateState) => void): Promise<UnlistenFn> =>
  listen<UpdateState>("update", (e) => handler(e.payload));
export const onLauncherUpdate = (handler: (v: LauncherUpdate) => void): Promise<UnlistenFn> =>
  listen<LauncherUpdate>("launcher_update", (e) => handler(e.payload));
/** The list or its status changed; fetch it with `serverList`. */
export const onServerList = (handler: () => void): Promise<UnlistenFn> => listen("server_list", handler);
/** A join added a recent server; fetch them with `savedServers`. */
export const onSavedServers = (handler: () => void): Promise<UnlistenFn> => listen("saved_servers", handler);
/** The SA DE the launcher ran has ended; ask `takeCrash` whether it ended abnormally. */
export const onGameEnded = (handler: () => void): Promise<UnlistenFn> => listen("game_ended", handler);
