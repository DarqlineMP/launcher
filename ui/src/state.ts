// The page's state: Rust's answers and what is selected on screen. Rust stays the source of truth; this is a copy.
import type {
  InstallStatus,
  LauncherState,
  LauncherUpdate,
  ListedServer,
  ListStatus,
  ProbeAnswer,
  SavedServers,
  SessionView,
  UpdateState,
} from "./api";

export type Screen = "list" | "wizard" | "updates" | "settings";
/** The three lists the list screen shows. */
export type Tab = "servers" | "favorites" | "recent";
export type WizardStep = "eula" | "detect" | "nick";
/** A column of the server table and its direction. */
export interface Sort {
  key: "name" | "mode" | "players" | "ping";
  dir: "asc" | "desc";
}

export const S = {
  screen: "list" as Screen,
  wizStep: "eula" as WizardStep,
  st: null as unknown as LauncherState,
  session: null as unknown as SessionView,
  update: { state: "idle" } as UpdateState,
  self: { state: "off" } as LauncherUpdate,
  servers: [] as ListedServer[],
  listStatus: { state: "loading" } as ListStatus,
  listExpires: null as number | null,
  saved: { favorites: [], recent: [] } as SavedServers,
  tab: "servers" as Tab,
  /** The last answer of each server by `host:port` in lowercase: null when it didn't answer, absent before any query. */
  probes: new Map<string, ProbeAnswer | null>(),
  /** The selected server by `host:port` in lowercase. */
  sel: null as string | null,
  q: "",
  /** `langs`: chosen languages in lowercase; a server with any of them is shown. */
  filters: { compat: true, full: false, empty: false, langs: [] as string[] },
  /** Servers and Favorites share it; Recent has its own, null for the order of joining. Neither is saved. */
  sort: { key: "players", dir: "desc" } as Sort,
  recentSort: null as Sort | null,
  installs: [] as InstallStatus[],
  instSel: 0,
  /** The joining dialog is open; it opens on Play and closes when the join settles or the player closes it. */
  joining: false,
};

let renderAll: () => void = () => {};
export const setRender = (fn: () => void) => (renderAll = fn);
export const render = () => renderAll();

export const serverLabel = (s: { host: string; port: number; name: string | null }) => s.name ?? `${s.host}:${s.port}`;
/** How the launcher keys a server: its address as listed or typed, the name in lowercase. */
export const addrKey = (s: { host: string; port: number }) => `${s.host.toLowerCase()}:${s.port}`;
