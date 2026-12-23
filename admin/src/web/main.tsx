import { useCallback, useEffect, useState, type FormEvent } from "react";
import { CHANNELS, type ChannelKind } from "../channels";
import { createRoot } from "react-dom/client";
import {
  MAX_AERIAL_VIDEOS,
  MAX_HOME_SCREENS,
  MAX_KEEP_DAYS,
  MAX_SCREEN_NAME_CHARS,
  addHomeScreen,
  allItemIds,
  cleanScreenName,
  defaultScreen,
  makeDefaultScreen,
  removeHomeScreen,
  WEEKDAYS,
  websiteDomain,
  type AerialQuality,
  type Config,
  type PongLevel,
  type ScreensaverMode,
  type FolderSettings,
  type HomeScreen,
  type Language,
  type Theme,
  MAX_WALLPAPER_BLUR,
  type LimitRule,
  type Scope,
  type WebsiteSettings,
  type ProgramSettings,
  type EmulatorSettings,
  type SnesFilter,
  type SnesAspect,
  newEmulator,
  checkAllowedHosts,
  DOS_UPLOAD_EXTENSIONS,
  SNES_ROM_EXTENSIONS,
  DOS_DRIVE_LETTERS,
  SNES_FILTERS,
  SNES_ASPECTS,
  type ProgramIcon,
  PROGRAM_ICONS,
  type Weekday,
  SLIDESHOW_MIN_SECS,
  SLIDESHOW_MAX_SECS,
  type SlideTransition,
} from "../config";
import { summarize, type UsageEntry } from "../usage-summary";
import { ICONS } from "./icons";
import type { SearchStatus } from "../app";

// ---------------------------------------------------------------------------
// API

async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    headers: { "Content-Type": "application/json", "X-Curator": "1" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `Request failed (${res.status})`);
  return data as T;
}

type Page = "loading" | "setup" | "login" | "settings";

// ISO 639-2 codes as used on discs, with names for the menu.
const LANGUAGES: [string, string][] = [
  ["deu", "German"],
  ["eng", "English"],
  ["fra", "French"],
  ["spa", "Spanish"],
  ["ita", "Italian"],
  ["nld", "Dutch"],
  ["por", "Portuguese"],
  ["pol", "Polish"],
  ["ces", "Czech"],
  ["dan", "Danish"],
  ["swe", "Swedish"],
  ["nor", "Norwegian"],
  ["fin", "Finnish"],
  ["tur", "Turkish"],
  ["rus", "Russian"],
  ["ell", "Greek"],
  ["hun", "Hungarian"],
  ["ara", "Arabic"],
  ["hin", "Hindi"],
  ["jpn", "Japanese"],
  ["kor", "Korean"],
  ["zho", "Chinese"],
  ["tha", "Thai"],
];
const languageName = (code: string) => LANGUAGES.find(([c]) => c === code)?.[1] ?? code;

// ---------------------------------------------------------------------------
// App

function App() {
  const [page, setPage] = useState<Page>("loading");
  const [setupAllowed, setSetupAllowed] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const s = await api<{ setUp: boolean; loggedIn: boolean; setupAllowed: boolean }>("GET", "/api/state");
      setSetupAllowed(s.setupAllowed);
      setPage(!s.setUp ? "setup" : s.loggedIn ? "settings" : "login");
    } catch (e) {
      setError((e as Error).message);
    }
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  if (error) return <Narrow title="curator"><div className="banner error">{error}</div></Narrow>;
  if (page === "loading") return null;
  if (page === "setup") {
    if (!setupAllowed) {
      return (
        <Narrow title="Welcome to curator">
          <p className="hint">
            The admin password hasn't been set yet. For safety, it can only be set on the media
            center computer itself: open <code className="path">http://127.0.0.1:{location.port || 80}/</code> there.
            Afterwards you can log in from this device.
          </p>
          <button onClick={refresh}>Check again</button>
        </Narrow>
      );
    }
    return <SetupPage onDone={refresh} />;
  }
  if (page === "login") return <LoginPage onDone={refresh} />;
  return <SettingsPage onLogout={refresh} />;
}

function Narrow({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <main>
      <div className="card narrow">
        <h1 style={{ marginBottom: 8 }}>{title}</h1>
        {children}
      </div>
    </main>
  );
}

function SetupPage({ onDone }: { onDone: () => void }) {
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (password !== confirm) return setError("The passwords don't match.");
    setBusy(true);
    try {
      await api("POST", "/api/setup", { password });
      onDone();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Narrow title="Welcome to curator">
      <p className="hint">
        Choose an admin password. You'll need it to change the media center's settings. Children
        shouldn't know it.
      </p>
      {error && <div className="banner error">{error}</div>}
      <form onSubmit={submit}>
        <label className="field">
          <span>Admin password (at least 8 characters)</span>
          <input type="password" autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} autoFocus />
        </label>
        <label className="field">
          <span>Repeat password</span>
          <input type="password" autoComplete="new-password" value={confirm} onChange={(e) => setConfirm(e.target.value)} />
        </label>
        <button className="primary" disabled={busy || !password}>Set password</button>
      </form>
    </Narrow>
  );
}

function LoginPage({ onDone }: { onDone: () => void }) {
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      await api("POST", "/api/login", { password });
      onDone();
    } catch (err) {
      setError((err as Error).message);
      setPassword("");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Narrow title="curator admin">
      {error && <div className="banner error">{error}</div>}
      <form onSubmit={submit}>
        <label className="field">
          <span>Admin password</span>
          <input type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} autoFocus />
        </label>
        <button className="primary" disabled={busy || !password}>Log in</button>
      </form>
    </Narrow>
  );
}

// ---------------------------------------------------------------------------
// Layout: left menu, pages with tabs

type Notice = { kind: "ok" | "warn" | "error"; text: string } | null;
type Status = {
  running: boolean;
  /** The home screen these values are about, and the one shown on the TV. */
  homeScreen?: string | null;
  activeHomeScreen?: string | null;
  /** Whether the home screen on the TV is locked (`locked` is about `homeScreen`). */
  activeLocked?: boolean;
  /** Media centers of this user besides the one connected to the admin panel. */
  extraInstances?: number;
  extraPids?: number[];
  /** The system no longer shuts down by itself on the remote's power key. */
  remotePowerFree?: boolean;
  configError?: string | null;
  error?: string | null;
  locked?: boolean;
  lockReason?: string | null;
  remainingSecs?: number | null;
  usedTodaySecs?: number;
  usedWeekSecs?: number;
  unlockedUntil?: number | null;
  remote?: { devices: string[]; calibrated: boolean; buttons: Record<string, string> } | null;
  /** The search index of `homeScreen`; missing from older media centers. */
  search?: SearchStatus | null;
};

function Icon({ name, size = 20 }: { name: string; size?: number }) {
  const icon = ICONS[name];
  if (!icon) return null;
  // Trusted, generated SVG data (src/web/icons.ts).
  return (
    <svg
      className="icon"
      width={size}
      height={size}
      viewBox={icon.viewBox}
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: icon.body }}
    />
  );
}

type TabDef = { id: string; label: string; icon: string; saves?: boolean };
const PAGES: { id: string; label: string; icon: string; tabs: TabDef[] }[] = [
  {
    id: "media",
    label: "Home screen & media",
    icon: "device-tv",
    tabs: [
      { id: "home", label: "Home screen", icon: "home", saves: true },
      { id: "discs", label: "Discs", icon: "disc", saves: true },
      { id: "folders", label: "Folders", icon: "folder", saves: true },
      { id: "tv", label: "TV", icon: "device-tv-old", saves: true },
      { id: "radio", label: "Radio", icon: "radio", saves: true },
      { id: "websites", label: "Websites", icon: "world", saves: true },
      { id: "screensaver", label: "Screensaver", icon: "moon-stars", saves: true },
      { id: "games", label: "Games", icon: "device-gamepad-2", saves: true },
      { id: "emulators", label: "Emulators", icon: "device-gamepad-2", saves: true },
      { id: "programs", label: "Programs", icon: "player-play", saves: true },
      { id: "power", label: "Power off", icon: "power", saves: true },
      { id: "remote", label: "Remote", icon: "device-remote" },
    ],
  },
  {
    id: "parental",
    label: "Parental control",
    icon: "shield-lock",
    tabs: [
      { id: "status", label: "Status", icon: "chart-bar" },
      { id: "limits", label: "Time limits", icon: "hourglass", saves: true },
      { id: "usage", label: "Usage", icon: "report-analytics", saves: true },
    ],
  },
  {
    id: "security",
    label: "Password & PIN",
    icon: "key",
    tabs: [
      { id: "pin", label: "PIN", icon: "lock", saves: true },
      { id: "password", label: "Admin password", icon: "password" },
      { id: "admin", label: "Admin interface", icon: "world" },
    ],
  },
];

/** `#/page/tab` → known page and tab. */
function route(hash: string): { page: (typeof PAGES)[number]; tab: TabDef } {
  const [pageId, tabId] = hash.replace(/^#\/?/, "").split("/");
  const page = PAGES.find((p) => p.id === pageId) ?? PAGES[0]!;
  const tab = page.tabs.find((t) => t.id === tabId) ?? page.tabs[0]!;
  return { page, tab };
}

function SettingsPage({ onLogout }: { onLogout: () => void }) {
  const [config, setConfig] = useState<Config | null>(null);
  const [saved, setSaved] = useState<string>("");
  const [pinSet, setPinSet] = useState(false);
  const [pinAutoSubmit, setPinAutoSubmit] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [busy, setBusy] = useState(false);
  const [hash, setHash] = useState(location.hash);
  // The home screen being edited / looked at; preset to the default (★) one.
  const [screenId, setScreenId] = useState<string | null>(null);
  const screen = config ? (config.home_screens.find((s) => s.id === screenId) ?? defaultScreen(config)) : null;
  // A new home screen the media center doesn't know yet has no status.
  const savedConfig = saved ? (JSON.parse(saved) as Config) : null;
  const screenIsSaved = !!screen && !!savedConfig && savedConfig.home_screens.some((s) => s.id === screen.id);
  const statusScreen = screenIsSaved ? screen.id : undefined;

  useEffect(() => {
    const onHash = () => {
      setHash(location.hash);
      setNotice(null);
    };
    addEventListener("hashchange", onHash);
    return () => removeEventListener("hashchange", onHash);
  }, []);

  const loadStatus = useCallback(() => {
    const query = statusScreen ? `?home_screen=${encodeURIComponent(statusScreen)}` : "";
    api<Status>("GET", `/api/status${query}`).then(setStatus).catch(() => setStatus(null));
  }, [statusScreen]);

  const loadConfig = useCallback(async () => {
    try {
      const r = await api<{ config: Config; pinSet: boolean; pinAutoSubmit: boolean; error?: string }>("GET", "/api/config");
      setConfig(r.config);
      setSaved(JSON.stringify(r.config));
      setScreenId((id) => id ?? defaultScreen(r.config).id);
      setPinSet(r.pinSet);
      setPinAutoSubmit(r.pinAutoSubmit);
      if (r.error) setNotice({ kind: "error", text: `${r.error} Saving will replace it.` });
    } catch (e) {
      setNotice({ kind: "error", text: (e as Error).message });
    }
  }, []);

  useEffect(() => {
    loadConfig();
  }, [loadConfig]);

  useEffect(() => {
    loadStatus();
    const timer = setInterval(loadStatus, 5000);
    return () => clearInterval(timer);
  }, [loadStatus]);

  if (!config || !screen) return <main>{notice && <div className={`banner ${notice.kind}`}>{notice.text}</div>}</main>;

  const setScreen = (s: HomeScreen) =>
    setConfig({ ...config, home_screens: config.home_screens.map((x) => (x.id === s.id ? s : x)) });
  const allIds = allItemIds(config);

  const { page, tab } = route(hash);
  const dirty = JSON.stringify(config) !== saved;

  const save = async () => {
    setBusy(true);
    setNotice(null);
    try {
      const r = await api<{ saved: boolean; applied: { ok: boolean; error?: string } }>("PUT", "/api/config", config);
      setSaved(JSON.stringify(config));
      if (r.applied.ok) setNotice({ kind: "ok", text: "Saved. The media center uses the new settings now." });
      else setNotice({ kind: "warn", text: `Saved, but not applied yet: ${r.applied.error} The settings apply when the media center starts.` });
      loadStatus();
    } catch (e) {
      setNotice({ kind: "error", text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const logout = async () => {
    await api("POST", "/api/logout").catch(() => {});
    onLogout();
  };

  let content: React.ReactNode;
  switch (`${page.id}/${tab.id}`) {
    case "media/home":
      content = (
        <>
          <HomeTab config={screen} setConfig={setScreen} />
          <SearchCard
            config={screen}
            setConfig={setScreen}
            savedOn={!!savedConfig?.home_screens.find((s) => s.id === screen.id)?.home.search}
            status={screenIsSaved && status?.homeScreen === screen.id ? (status.search ?? null) : null}
            reload={loadStatus}
            setNotice={setNotice}
          />
          <RestartCard status={status} reload={loadStatus} setNotice={setNotice} />
        </>
      );
      break;
    case "media/discs":
      content = <DiscsTab config={screen} setConfig={setScreen} />;
      break;
    case "media/folders":
      content = (
        <>
          <FoldersSection folders={screen.folders} allIds={allIds} onChange={(folders) => setScreen({ ...screen, folders })} />
          <SlideshowCard config={screen} setConfig={setScreen} />
        </>
      );
      break;
    case "media/websites":
      content = <WebsitesSection websites={screen.websites} allIds={allIds} onChange={(websites) => setScreen({ ...screen, websites })} />;
      break;
    case "media/games":
      content = <GamesTab config={screen} setConfig={setScreen} />;
      break;
    case "media/tv":
      content = <ChannelsTab kind="tv" config={screen} setConfig={setScreen} />;
      break;
    case "media/radio":
      content = <ChannelsTab kind="radio" config={screen} setConfig={setScreen} />;
      break;
    case "media/screensaver":
      content = <ScreensaverTab config={config} setConfig={setConfig} />;
      break;
    case "media/emulators":
      content = <EmulatorsSection emulators={screen.emulators} allIds={allIds} onChange={(emulators) => setScreen({ ...screen, emulators })} />;
      break;
    case "media/programs":
      content = <ProgramsSection programs={screen.programs} allIds={allIds} onChange={(programs) => setScreen({ ...screen, programs })} />;
      break;
    case "media/power":
      content = <PowerTab config={config} setConfig={setConfig} status={status} />;
      break;
    case "media/remote":
      content = <RemoteTab status={status} reload={loadStatus} setNotice={setNotice} />;
      break;
    case "parental/status":
      content = (
        <StatusTab
          status={status}
          reload={loadStatus}
          setNotice={setNotice}
          pinSet={pinSet}
          screen={screen}
          saved={screenIsSaved}
          config={config}
        />
      );
      break;
    case "parental/limits":
      content = (
        <LimitsTab
          status={status}
          limits={screen.limits}
          onChange={(limits) => setScreen({ ...screen, limits })}
        />
      );
      break;
    case "parental/usage":
      content = <UsageTab config={config} setConfig={setConfig} setNotice={setNotice} />;
      break;
    case "security/admin":
      content = <AdminInterfaceTab />;
      break;
    case "security/pin":
      content = (
        <PinTab
          pinSet={pinSet}
          autoSubmit={pinAutoSubmit}
          doubling={config.parental.pin_backoff_doubling}
          onDoubling={(pin_backoff_doubling) => setConfig({ ...config, parental: { ...config.parental, pin_backoff_doubling } })}
          onPinChanged={async (text) => {
            await loadConfig();
            setNotice({ kind: "ok", text });
          }}
          setNotice={setNotice}
        />
      );
      break;
    default:
      content = <ChangePassword />;
  }

  return (
    <div className="layout">
      <nav className="sidebar">
        <div className="brand">
          <strong>{defaultScreen(config).home.title}</strong>
          <span>Admin</span>
        </div>
        <StatusLine status={status} />
        <ul>
          {PAGES.map((p) => (
            <li key={p.id}>
              <a href={`#/${p.id}`} className={p.id === page.id ? "active" : ""}>
                <Icon name={p.icon} /> {p.label}
              </a>
            </li>
          ))}
        </ul>
        <button className="logout" onClick={logout}>
          <Icon name="logout" /> Log out
        </button>
      </nav>

      <main className="content">
        <h1>{page.label}</h1>
        {page.tabs.length > 1 && (
          <div className="tabs" role="tablist">
            {page.tabs.map((t) => (
              <a key={t.id} role="tab" href={`#/${page.id}/${t.id}`} className={t.id === tab.id ? "active" : ""}>
                <Icon name={t.icon} size={18} /> {t.label}
              </a>
            ))}
          </div>
        )}
        {notice && <div className={`banner ${notice.kind}`}>{notice.text}</div>}
        <ExtraInstancesBanner status={status} reload={loadStatus} setNotice={setNotice} />
        {SCREEN_TABS.includes(`${page.id}/${tab.id}`) && (
          <ScreenBar
            config={config}
            setConfig={setConfig}
            screen={screen}
            select={setScreenId}
            manage={page.id === "media"}
            activeId={status?.activeHomeScreen ?? null}
          />
        )}
        {content}
        {tab.saves && (
          <div className="savebar">
            <button className="primary" onClick={save} disabled={busy || !dirty}>
              {busy ? "Saving…" : "Save and apply"}
            </button>
            {dirty && <span className="hint" style={{ margin: 0 }}>Unsaved changes (all tabs)</span>}
          </div>
        )}
      </main>
    </div>
  );
}

function StatusLine({ status }: { status: Status | null }) {
  if (!status) return null;
  if (!status.running) {
    return (
      <span className="status">
        <span className="dot" /> Media center is not running{status.error ? ` (${status.error})` : ""}
      </span>
    );
  }
  return (
    <span className="status">
      <span className={`dot ${status.activeLocked ? "locked" : "on"}`} /> {status.activeLocked ? "Locked" : "Media center is running"}
      {status.configError ? ` — settings problem: ${status.configError}` : ""}
    </span>
  );
}

type ConfigProps = { config: Config; setConfig: (c: Config) => void };
type ScreenProps = { config: HomeScreen; setConfig: (s: HomeScreen) => void };

/** The tabs that belong to one home screen (they show the home screen bar). */
const SCREEN_TABS = ["media/home", "media/discs", "media/folders", "media/websites", "media/games", "media/emulators", "media/programs", "parental/status", "parental/limits"];

/** Choose a home screen; on the media page also create, rename, star and delete them. */
function ScreenBar(props: {
  config: Config;
  setConfig: (c: Config) => void;
  screen: HomeScreen;
  select: (id: string) => void;
  manage: boolean;
  activeId: string | null;
}) {
  const { config, setConfig, screen, select, manage, activeId } = props;
  // `null`: no form; otherwise the title being entered for a new one or for renaming.
  const [form, setForm] = useState<{ mode: "new" | "rename"; name: string } | null>(null);
  const name = form ? cleanScreenName(form.name) : null;
  const update = (screens: HomeScreen[]) => setConfig({ ...config, home_screens: screens });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!form || name === null) return;
    if (form.mode === "new") {
      const created = addHomeScreen(config, name);
      setConfig(created.config);
      select(created.id);
    } else {
      update(config.home_screens.map((s) => (s.id === screen.id ? { ...s, name } : s)));
    }
    setForm(null);
  };
  const remove = () => {
    if (!confirm(`Delete the home screen "${screen.name}" with its items and time limits?`)) return;
    setConfig(removeHomeScreen(config, screen.id));
    select(defaultScreen(config).id);
  };

  return (
    <section className="card screen-bar">
      <div className="row">
        <Icon name={screen.default ? "star-filled" : "star"} size={20} />
        <select aria-label="Home screen" value={screen.id} onChange={(e) => select(e.target.value)}>
          {config.home_screens.map((s) => (
            <option key={s.id} value={s.id}>
              {s.default ? "★ " : ""}
              {s.name}
              {s.id === activeId ? " (on the TV)" : ""}
            </option>
          ))}
        </select>
        {manage && (
          <>
            <button disabled={config.home_screens.length >= MAX_HOME_SCREENS} onClick={() => setForm({ mode: "new", name: "" })}>
              <Icon name="plus" size={16} /> New
            </button>
            <button onClick={() => setForm({ mode: "rename", name: screen.name })}>
              <Icon name="pencil" size={16} /> Rename
            </button>
            <button
              disabled={screen.default}
              title="The default home screen is shown at the start and preselected here."
              onClick={() => setConfig(makeDefaultScreen(config, screen.id))}
            >
              <Icon name="star" size={16} /> Make default
            </button>
            <button disabled={screen.default} onClick={remove}>
              <Icon name="trash" size={16} /> Delete
            </button>
          </>
        )}
      </div>
      {form && (
        <form className="row" onSubmit={submit} style={{ marginTop: 10 }}>
          <input
            type="text"
            autoFocus
            maxLength={MAX_SCREEN_NAME_CHARS}
            placeholder="Short title, e.g. Kids"
            value={form.name}
            onChange={(e) => setForm({ ...form, name: e.target.value })}
            style={{ maxWidth: 280 }}
          />
          <button className="primary" type="submit" disabled={name === null}>
            {form.mode === "new" ? "Create" : "Rename"}
          </button>
          <button type="button" onClick={() => setForm(null)}>
            Cancel
          </button>
          {form.mode === "new" && <small className="hint" style={{ margin: 0 }}>Starts as a copy of the default home screen.</small>}
        </form>
      )}
    </section>
  );
}

function HomeTab({ config, setConfig }: ScreenProps) {
  return (
    <section className="card">
      <label className="toggle">
        <input
          type="checkbox"
          checked={config.home.show_title}
          onChange={(e) => setConfig({ ...config, home: { ...config.home, show_title: e.target.checked } })}
        />
        <span>
          Show a title
          <small>Shown in the top-left corner of the media center.</small>
        </span>
      </label>
      <label className="field" style={{ marginTop: 6 }}>
        <span>Title</span>
        <input
          type="text"
          maxLength={60}
          value={config.home.title}
          disabled={!config.home.show_title}
          placeholder="curator"
          onChange={(e) => setConfig({ ...config, home: { ...config.home, title: e.target.value } })}
          onBlur={() => {
            const title = config.home.title.trim().replace(/\p{Cc}/gu, "") || "curator";
            setConfig({ ...config, home: { ...config.home, title } });
          }}
        />
      </label>
      <label className="field" style={{ marginTop: 6 }}>
        <span>Language</span>
        <select
          value={config.home.language}
          onChange={(e) => setConfig({ ...config, home: { ...config.home, language: e.target.value as Language } })}
        >
          <option value="auto">Automatic (the computer's language, otherwise English)</option>
          <option value="en">English</option>
          <option value="de">Deutsch (German)</option>
        </select>
        <small className="hint">Language of the media center on the TV (and of the website window).</small>
      </label>
      <label className="field" style={{ marginTop: 6 }}>
        <span>Theme</span>
        <select
          value={config.home.theme}
          onChange={(e) => setConfig({ ...config, home: { ...config.home, theme: e.target.value as Theme } })}
        >
          <option value="dark">Dark</option>
          <option value="light">Light</option>
        </select>
        <small className="hint">Colors of the home screen on the TV.</small>
      </label>
      <WallpaperField config={config} setConfig={setConfig} />
    </section>
  );
}

/** "Index: 12,345 files and folders in 3 of 3 folders, built today 10:42" and the like. */
export function searchStatusText(s: SearchStatus, now = new Date()): string {
  if (s.building) return "Building the index…";
  if (s.builtAt === null || s.indexedFolders === 0) return "No index yet.";
  const built = new Date(s.builtAt * 1000);
  const time = built.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  const dayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const when =
    built.getTime() >= dayStart
      ? `today ${time}`
      : built.getTime() >= dayStart - 86_400_000
        ? `yesterday ${time}`
        : `${built.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" })} ${time}`;
  const what = s.entries === 1 ? "file or folder" : "files and folders";
  return `Index: ${s.entries.toLocaleString("en-US")} ${what} in ${s.indexedFolders} of ${s.folders} folder${s.folders === 1 ? "" : "s"}, built ${when}`;
}

/** The TV's search: on/off (saved with the settings) and its index (at once, over the control socket). */
function SearchCard(props: ScreenProps & { savedOn: boolean; status: SearchStatus | null; reload: () => void; setNotice: (n: Notice) => void }) {
  const { config, setConfig, status } = props;
  const [busy, setBusy] = useState(false);
  // The answer to the button, shown below it.
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const reindex = async () => {
    setBusy(true);
    setResult(null);
    try {
      await api("POST", "/api/search/reindex");
      setResult({ ok: true, text: "The TV rebuilds the search index now." });
      setTimeout(props.reload, 1000);
    } catch (e) {
      setResult({ ok: false, text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="card">
      <label className="toggle">
        <input
          type="checkbox"
          checked={config.home.search}
          onChange={(e) => setConfig({ ...config, home: { ...config.home, search: e.target.checked } })}
        />
        <span>
          Search
          <small>
            A search button at the top right of the TV's home screen finds files and folders in this home screen's folders by
            name (all words, any order, upper/lower case doesn't matter). The TV keeps an index of the names; it is rebuilt
            when folders change, once a day, and with the button below.
          </small>
        </span>
      </label>
      <button onClick={reindex} disabled={busy || !props.savedOn} style={{ marginTop: 6 }}>
        <Icon name="refresh" size={18} /> {busy ? "Starting…" : "Rebuild the search index"}
      </button>
      {result && (
        <small className="hint" style={{ display: "block", marginTop: 8, color: result.ok ? undefined : "var(--err-text)" }}>
          {result.text}
        </small>
      )}
      {!props.savedOn && config.home.search && (
        <small className="hint" style={{ display: "block", marginTop: 8 }}>
          Available after "Save and apply".
        </small>
      )}
      {props.savedOn && status?.enabled && (
        <small className="hint" style={{ display: "block", marginTop: 8 }}>
          {searchStatusText(status)}
        </small>
      )}
    </section>
  );
}

/** Same limit as the server (wallpapers.ts). */
const MAX_WALLPAPER_BYTES = 10 * 1024 * 1024;
const WALLPAPER_TYPES = ["image/jpeg", "image/png", "image/webp", "image/avif"];

/** The home screen's wallpaper: uploaded at once, in the settings after "Save and apply". */
function WallpaperField({ config, setConfig }: ScreenProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [blurText, setBlurText] = useState(String(config.home.wallpaper_blur));
  useEffect(() => setBlurText(String(config.home.wallpaper_blur)), [config.home.wallpaper_blur]);
  const setHome = (patch: Partial<HomeScreen["home"]>) => setConfig({ ...config, home: { ...config.home, ...patch } });
  const { wallpaper } = config.home;

  const upload = async (file: File) => {
    setError(null);
    if (file.size > MAX_WALLPAPER_BYTES) {
      setError("The picture is too big (at most 10 MB).");
      return;
    }
    if (file.size === 0) {
      setError("The file is empty.");
      return;
    }
    setBusy(true);
    try {
      const res = await fetch("/api/wallpaper", { method: "POST", headers: { "X-Curator": "1", "Content-Type": "application/octet-stream" }, body: file });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error ?? `Upload failed (${res.status})`);
      setHome({ wallpaper: data.file });
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <div className="field" style={{ marginTop: 6 }}>
        <span>Wallpaper</span>
        <div className="wallpaper">
          <div className="wallpaper-preview">
            {wallpaper ? <img key={wallpaper} src={`/api/wallpaper/${wallpaper}`} alt="" /> : <span className="hint">none</span>}
          </div>
          <div className="row">
            <label className={`upload small${busy ? " busy" : ""}`}>
              <button type="button" className="small" disabled={busy} onClick={(e) => (e.currentTarget.nextElementSibling as HTMLInputElement).click()}>
                {busy ? "Uploading…" : wallpaper ? "Choose another picture…" : "Choose a picture…"}
              </button>
              <input
                type="file"
                hidden
                accept={WALLPAPER_TYPES.join(",")}
                onChange={(e) => {
                  const file = e.target.files?.[0];
                  e.target.value = "";
                  if (file) void upload(file);
                }}
              />
            </label>
            {wallpaper && (
              <button type="button" className="small" disabled={busy} onClick={() => setHome({ wallpaper: null })}>
                <Icon name="trash" size={16} /> Remove
              </button>
            )}
          </div>
        </div>
        <small className="hint">JPEG, PNG, WebP or AVIF, at most 10 MB. Shown behind the tiles after "Save and apply".</small>
        {error && <small className="hint" style={{ color: "var(--err-text)" }}>{error}</small>}
      </div>
      {wallpaper && (
        <label className="field" style={{ marginTop: 6 }}>
          <span>Blur the wallpaper (px)</span>
          <input
            type="number"
            min={0}
            max={MAX_WALLPAPER_BLUR}
            step={1}
            value={blurText}
            style={{ maxWidth: 120 }}
            onChange={(e) => {
              setBlurText(e.target.value);
              const n = Number(e.target.value);
              if (e.target.value !== "" && Number.isInteger(n) && n >= 0 && n <= MAX_WALLPAPER_BLUR) setHome({ wallpaper_blur: n });
            }}
            onBlur={() => setBlurText(String(config.home.wallpaper_blur))}
          />
          <small className="hint">0 = sharp (0 to {MAX_WALLPAPER_BLUR}). The tiles are frosted glass: they blur the wallpaper twice as much, at least 24 px.</small>
        </label>
      )}
    </>
  );
}

/** The TV / Radio tab: which of the built-in channels this home screen shows. */
function ChannelsTab({ kind, config, setConfig }: ScreenProps & { kind: ChannelKind }) {
  const all = CHANNELS[kind];
  const chosen = new Set(config[kind]);
  // Saved in the list's order; ids the list no longer knows are dropped on a change.
  const save = (ids: Set<string>) => setConfig({ ...config, [kind]: all.filter((c) => ids.has(c.id)).map((c) => c.id) });
  const toggle = (id: string, on: boolean) => {
    const next = new Set(chosen);
    if (on) next.add(id);
    else next.delete(id);
    save(next);
  };
  const groups = [...new Set(all.map((c) => c.group))];
  const count = all.filter((c) => chosen.has(c.id)).length;
  const tv = kind === "tv";
  return (
    <section className="card">
      <p className="hint">
        {tv
          ? "German public TV channels, played live from the internet. The chosen ones appear in the \"TV\" row of the home screen; up / down (or next / previous) switch to the other chosen channels while watching."
          : "German public radio stations, played live from the internet. The chosen ones appear in the \"Radio\" row of the home screen; left / right switch to the other chosen stations."}{" "}
        Some streams only play from within Germany. TV and radio count as usage time and stop when the time is up.
      </p>
      <div className="channel-actions">
        <span>
          {count} of {all.length} chosen
        </span>
        <button type="button" onClick={() => save(new Set(all.map((c) => c.id)))}>
          Choose all
        </button>
        <button type="button" onClick={() => save(new Set())}>
          None
        </button>
      </div>
      {groups.map((group) => (
        <div key={group} className="channel-group">
          <h3>{group}</h3>
          <div className={`channel-grid ${kind}`}>
            {all
              .filter((c) => c.group === group)
              .map((c) => (
                <label key={c.id} className={`channel${chosen.has(c.id) ? " chosen" : ""}`}>
                  <input type="checkbox" checked={chosen.has(c.id)} onChange={(e) => toggle(c.id, e.target.checked)} />
                  <span className="channel-plate" style={{ background: c.plate }}>
                    <img src={`/api/broadcast/${kind}/${c.id}`} alt="" loading="lazy" />
                  </span>
                  <span className="channel-name">{c.name}</span>
                </label>
              ))}
          </div>
        </div>
      ))}
    </section>
  );
}

function GamesTab({ config, setConfig }: ScreenProps) {
  const { pong, bricks, blocks, dodger } = config.games;
  const setBlocks = (patch: Partial<typeof blocks>) =>
    setConfig({ ...config, games: { ...config.games, blocks: { ...blocks, ...patch } } });
  const setPong = (patch: Partial<typeof pong>) =>
    setConfig({ ...config, games: { ...config.games, pong: { ...pong, ...patch } } });
  const setBricks = (patch: Partial<typeof bricks>) =>
    setConfig({ ...config, games: { ...config.games, bricks: { ...bricks, ...patch } } });
  return (
    <>
      <section className="card">
        <p className="hint">
          Games appear in the "Games" row of the home screen. They are played with USB gamepads (SNES, Xbox or
          PlayStation style; just plug them in), the remote's arrows or the keyboard, and count as usage time like
          everything else.
        </p>
        <label className="toggle">
          <input type="checkbox" checked={pong.enabled} onChange={(e) => setPong({ enabled: e.target.checked })} />
          <span>
            Ping Pong
            <small>For 1 player (against the computer) or 2 players against each other.</small>
          </span>
        </label>
        <label className="field" style={{ marginTop: 10 }}>
          <span>The computer plays</span>
          <select
            value={pong.computer_level}
            disabled={!pong.enabled}
            onChange={(e) => setPong({ computer_level: e.target.value as PongLevel })}
          >
            <option value="easy">Easy (for younger children)</option>
            <option value="normal">Normal</option>
            <option value="hard">Hard</option>
          </select>
        </label>
        <label className="field inline">
          <span>Points to win</span>
          <input
            type="number"
            min={3}
            max={21}
            value={pong.points_to_win}
            disabled={!pong.enabled}
            onChange={(e) => setPong({ points_to_win: Math.min(21, Math.max(3, Math.round(Number(e.target.value) || 7))) })}
          />
        </label>
      </section>
      <section className="card">
        <label className="toggle">
          <input type="checkbox" checked={bricks.enabled} onChange={(e) => setBricks({ enabled: e.target.checked })} />
          <span>
            Brick Breaker
            <small>
              For 1 player: bounce the ball off the paddle and clear the walls of bricks. 24 stages (some with moving
              walls) and 8 bonus stages; darker bricks give more points and make the ball faster.
            </small>
          </span>
        </label>
        <label className="field inline" style={{ marginTop: 10 }}>
          <span>Paddles (lives) at the start</span>
          <input
            type="number"
            min={1}
            max={99}
            value={bricks.lives}
            disabled={!bricks.enabled}
            onChange={(e) => setBricks({ lives: Math.min(99, Math.max(1, Math.round(Number(e.target.value) || 5))) })}
          />
          <small className="hint">More are earned with points: one every 1000, up to 10 000 points.</small>
        </label>
        <label className="toggle">
          <input
            type="checkbox"
            checked={bricks.sound}
            disabled={!bricks.enabled}
            onChange={(e) => setBricks({ sound: e.target.checked })}
          />
          <span>
            Sound
            <small>Short beeps for the ball, bricks and lost paddles. Can also be switched on the TV in the game's menu.</small>
          </span>
        </label>
      </section>
      <section className="card">
        <label className="toggle">
          <input
            type="checkbox"
            checked={dodger.enabled}
            onChange={(e) => setConfig({ ...config, games: { ...config.games, dodger: { ...dodger, enabled: e.target.checked } } })}
          />
          <span>
            Star Dodger
            <small>For 1 player: steer the ball left and right past the balls coming down. It gets faster every 10 balls; one hit ends the game. Keeps a high score list with 3-letter names.</small>
          </span>
        </label>
        <label className="toggle">
          <input
            type="checkbox"
            checked={dodger.sound}
            disabled={!dodger.enabled}
            onChange={(e) => setConfig({ ...config, games: { ...config.games, dodger: { ...dodger, sound: e.target.checked } } })}
          />
          <span>
            Sound
            <small>Can also be switched on the TV in the game's menu.</small>
          </span>
        </label>
        <label className="toggle">
          <input
            type="checkbox"
            checked={dodger.music}
            disabled={!dodger.enabled}
            onChange={(e) => setConfig({ ...config, games: { ...config.games, dodger: { ...dodger, music: e.target.checked } } })}
          />
          <span>
            Music
            <small>Three retro tunes in random order while playing. Can also be switched on the TV in the game's menu.</small>
          </span>
        </label>
      </section>
      <section className="card">
        <label className="toggle">
          <input type="checkbox" checked={blocks.enabled} onChange={(e) => setBlocks({ enabled: e.target.checked })} />
          <span>
            Block Stacker
            <small>
              Falling blocks: fill complete rows to clear them. For 1 player (endless, or clear 25 lines), or 2 players
              side by side. Brick Breaker and Block Stacker keep high score lists with the players' names.
            </small>
          </span>
        </label>
        <label className="field inline" style={{ marginTop: 10 }}>
          <span>Start level</span>
          <input
            type="number"
            min={0}
            max={9}
            value={blocks.start_level}
            disabled={!blocks.enabled}
            onChange={(e) => setBlocks({ start_level: Math.min(9, Math.max(0, Math.round(Number(e.target.value) || 0))) })}
          />
          <small className="hint">0 is the slowest. Can also be changed on the TV in the game's menu.</small>
        </label>
        <label className="toggle">
          <input type="checkbox" checked={blocks.sound} disabled={!blocks.enabled} onChange={(e) => setBlocks({ sound: e.target.checked })} />
          <span>
            Sound
            <small>Can also be switched on the TV in the game's menu.</small>
          </span>
        </label>
      </section>
    </>
  );
}

type AerialDownload =
  | { status: "done"; bytes: number }
  | { status: "waiting" }
  | { status: "downloading"; received: number; total: number | null }
  | { status: "error"; error: string };
type AerialInfo = {
  videos: { id: string; name: string; location: string; type: string; timeOfDay: string; size: number | null; fallback: boolean }[];
  fetchedAt: number | null;
  error: string | null;
  downloads: Record<string, AerialDownload>;
  freeBytes: number | null;
};

const formatBytes = (bytes: number) =>
  bytes >= 1024 ** 3 ? `${(bytes / 1024 ** 3).toFixed(1)} GB` : `${Math.round(bytes / 1024 ** 2)} MB`;

const VIDEO_GROUPS: [string, string][] = [
  ["landscape", "Landscapes"],
  ["cityscape", "Cities"],
  ["underwater", "Underwater"],
  ["space", "Space"],
  ["other", "Other"],
];

const SCREENSAVER_MODES: { id: ScreensaverMode; label: string; hint: string }[] = [
  { id: "off", label: "Off", hint: "No screensaver. The computer may switch the screen off as usual." },
  {
    id: "title",
    label: "Moving title",
    hint: "The title moves slowly across a very dark screen whose color changes a little every minute. Needs nothing extra.",
  },
  {
    id: "aerial",
    label: "Aerial videos",
    hint: "Flights over landscapes, cities, the sea and Earth from space, like on an Apple TV, in random order without sound. Up to 10 videos are downloaded once and stored on this computer.",
  },
];

function PowerTab({ config, setConfig, status }: ConfigProps & { status: Status | null }) {
  const enabled = config.power.enabled;
  return (
    <section className="card">
      <p className="hint">For all home screens. The button on the computer itself always works.</p>
      <label className="toggle">
        <input type="checkbox" checked={enabled} onChange={(e) => setConfig({ ...config, power: { enabled: e.target.checked } })} />
        <span>Allow turning off from the TV</span>
      </label>
      <p className="hint">
        {enabled
          ? "The TV shows the power button (exit, log out, shut down) and the remote's power key shuts the computer down. With a PIN, both ask for it."
          : "No power button on the TV, and the remote's power key and Ctrl+Q do nothing. To turn the computer off, press the button on the computer."}
      </p>
      {status?.remotePowerFree === false && (
        <p className="hint">
          <strong>Not set up yet:</strong> the system still reacts to the remote's power key by itself and shuts down at once, whatever is set here.
          Run this once on the computer, from an account with admin rights, and choose the remote: <code>scripts/remote-access.sh</code>
        </p>
      )}
    </section>
  );
}

function ScreensaverTab({ config, setConfig }: ConfigProps) {
  const s = config.screensaver;
  const set = (patch: Partial<Config["screensaver"]>) => setConfig({ ...config, screensaver: { ...s, ...patch } });
  const [info, setInfo] = useState<AerialInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(
    async (refresh = false) => {
      try {
        setInfo(await api<AerialInfo>("GET", `/api/aerial?quality=${s.aerial_quality}${refresh ? "&refresh=1" : ""}`));
        setError(null);
      } catch (e) {
        setError((e as Error).message);
      }
    },
    [s.aerial_quality],
  );
  useEffect(() => {
    if (s.mode !== "aerial") return;
    load();
    // Sizes arrive in the background, downloads progress.
    const timer = setInterval(() => load(), 4000);
    return () => clearInterval(timer);
  }, [s.mode, load]);

  const chosen = new Set(s.aerial_videos);
  const toggle = (id: string, on: boolean) =>
    set({ aerial_videos: on ? [...s.aerial_videos, id] : s.aerial_videos.filter((v) => v !== id) });
  const total = (info?.videos ?? []).filter((v) => chosen.has(v.id)).reduce((sum, v) => sum + (v.size ?? 0), 0);

  const state = (id: string) => {
    const d = info?.downloads[id];
    if (!d) return <small className="hint">downloads after saving</small>;
    switch (d.status) {
      case "done":
        return <small className="aerial-done">downloaded</small>;
      case "waiting":
        return <small className="hint">waiting</small>;
      case "downloading":
        return <small className="hint">{d.total ? `${Math.floor((d.received / d.total) * 100)} %` : formatBytes(d.received)}</small>;
      case "error":
        return <small className="aerial-error">failed: {d.error}</small>;
    }
  };

  return (
    <>
      <section className="card">
        <p className="hint">
          Shown on the TV after a while without any button press, so no picture stays on the screen for long. Any
          button ends it (and does nothing else). Never shown over a movie or a website; with music it's shown and the
          music keeps playing. While a
          screensaver is set up, the computer doesn't switch the screen off, so the TV keeps its picture.
        </p>
        {SCREENSAVER_MODES.map((m) => (
          <label className="toggle" key={m.id}>
            <input type="radio" name="screensaver-mode" checked={s.mode === m.id} onChange={() => set({ mode: m.id })} />
            <span>
              {m.label}
              <small>{m.hint}</small>
            </span>
          </label>
        ))}
        <label className="field inline" style={{ marginTop: 10 }}>
          <span>Start after</span>
          <input
            type="number"
            min={1}
            max={240}
            value={s.idle_minutes}
            disabled={s.mode === "off"}
            onChange={(e) => set({ idle_minutes: Math.min(240, Math.max(1, Math.round(Number(e.target.value) || 1))) })}
          />
          <small className="hint">minutes without input</small>
        </label>
      </section>

      {s.mode === "aerial" && (
        <section className="card">
          <h2>Aerial videos</h2>
          <label className="field" style={{ marginTop: 10 }}>
            <span>Quality</span>
            <select value={s.aerial_quality} onChange={(e) => set({ aerial_quality: e.target.value as AerialQuality })}>
              <option value="1080p_h264">Full HD, H.264 (works everywhere, 300–600 MB per video)</option>
              <option value="1080p_hevc">Full HD, HEVC (smaller, 100–400 MB; needs a computer from about 2016 on)</option>
              <option value="4k_hevc">4K, HEVC (for 4K TVs, 500–900 MB; needs a recent computer)</option>
            </select>
            <small className="hint">Changing it downloads the chosen videos again; the old files are deleted afterwards.</small>
          </label>
          <p className="hint" style={{ marginBottom: 8 }}>
            <strong>
              {s.aerial_videos.length} of {MAX_AERIAL_VIDEOS} chosen
            </strong>
            {total > 0 && ` · about ${formatBytes(total)}`}
            {info?.freeBytes != null && ` · ${formatBytes(info.freeBytes)} free on this computer`}
            {". "}Downloads start after "Save and apply", one after the other. Until the first one is done, the moving
            title is shown.
          </p>
          {error && <div className="banner error">{error}</div>}
          {info?.error && <div className="banner warn">{info.error}</div>}
          {!info && !error && <p className="hint">Loading the list of videos…</p>}
          {info &&
            VIDEO_GROUPS.map(([type, label]) => {
              const videos = info.videos.filter((v) => v.type === type);
              if (videos.length === 0) return null;
              return (
                <div key={type} className="aerial-group">
                  <h3>{label}</h3>
                  {videos.map((v) => (
                    <label className="aerial-video" key={v.id}>
                      <input
                        type="checkbox"
                        checked={chosen.has(v.id)}
                        disabled={!chosen.has(v.id) && s.aerial_videos.length >= MAX_AERIAL_VIDEOS}
                        onChange={(e) => toggle(v.id, e.target.checked)}
                      />
                      <span className="aerial-name">
                        {v.name}
                        <small>
                          {[v.location, v.timeOfDay].filter(Boolean).join(" · ")}
                          {v.fallback && " · only in 4K"}
                        </small>
                      </span>
                      <span className="aerial-size">
                        {v.size ? formatBytes(v.size) : "…"}
                        {chosen.has(v.id) && state(v.id)}
                      </span>
                    </label>
                  ))}
                </div>
              );
            })}
          {/* Chosen videos that are no longer in the list. */}
          {info &&
            s.aerial_videos
              .filter((id) => !info.videos.some((v) => v.id === id))
              .map((id) => (
                <label className="aerial-video" key={id}>
                  <input type="checkbox" checked onChange={() => toggle(id, false)} />
                  <span className="aerial-name">
                    Unknown video<small>{id} · no longer in the list</small>
                  </span>
                </label>
              ))}
          {info && (
            <p className="hint" style={{ marginTop: 14 }}>
              Videos © Apple, downloaded from Apple's server. List of videos from the{" "}
              <a href="https://github.com/AerialWindows/Aerial" target="_blank" rel="noreferrer">
                AerialWindows/Aerial
              </a>{" "}
              project{info.fetchedAt ? `, updated ${new Date(info.fetchedAt).toLocaleDateString()}` : ""}.{" "}
              <button className="link" onClick={() => load(true)}>
                Update the list
              </button>
            </p>
          )}
        </section>
      )}
    </>
  );
}

/** More than one media center runs: the one on the TV may not get the changes. */
function ExtraInstancesBanner(props: { status: Status | null; reload: () => void; setNotice: (n: Notice) => void }) {
  const [busy, setBusy] = useState(false);
  const extra = props.status?.extraInstances ?? 0;
  if (extra === 0) return null;
  const stop = async () => {
    setBusy(true);
    try {
      const r = await api<{ ended: number }>("POST", "/api/instances/stop-extra");
      props.setNotice({ kind: "ok", text: `Ended ${r.ended === 1 ? "the extra media center" : `${r.ended} extra media centers`}.` });
      setTimeout(props.reload, 1500);
    } catch (e) {
      props.setNotice({ kind: "error", text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  const total = extra + (props.status?.running ? 1 : 0);
  return (
    <div className="banner warn">
      <strong>{total > 1 ? `${total} media centers are running.` : "A media center is running that the admin panel can't reach."}</strong>{" "}
      The one on the TV may not get your changes.{" "}
      {props.status?.running ? (
        <button onClick={stop} disabled={busy}>
          {busy ? "Ending…" : extra === 1 ? "End the extra one" : "End the extra ones"}
        </button>
      ) : (
        "Log the media center account out and in again, or restart the computer."
      )}
      {(props.status?.extraPids?.length ?? 0) > 0 && (
        <small className="banner-hint">
          {props.status?.running ? "If that doesn't help, run" : "Or run"} this in a terminal on the media center
          computer (from an account with admin rights): <code>sudo kill {props.status!.extraPids!.join(" ")}</code>
        </small>
      )}
    </div>
  );
}

function RestartCard(props: { status: Status | null; reload: () => void; setNotice: (n: Notice) => void }) {
  const [busy, setBusy] = useState(false);
  const restart = async () => {
    if (!confirm("Restart the media center? Whatever plays right now stops.")) return;
    setBusy(true);
    try {
      await api("POST", "/api/restart");
      props.setNotice({ kind: "ok", text: "The media center restarts now (the TV is dark for a moment)." });
      setTimeout(props.reload, 4000);
    } catch (e) {
      props.setNotice({ kind: "error", text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="card">
      <h2>Media center</h2>
      <p className="hint">
        Starts the media center again, e.g. after an update (<code>scripts/install.sh --update</code>) or when it doesn't react.
        Whatever plays right now stops.
      </p>
      <button onClick={restart} disabled={busy || !props.status?.running}>
        <Icon name="power" size={18} /> {busy ? "Restarting…" : "Restart media center"}
      </button>
      {props.status && !props.status.running && <small className="hint">The media center is not running.</small>}
    </section>
  );
}

function DiscsTab({ config, setConfig }: ScreenProps) {
  const setDiscs = (patch: Partial<HomeScreen["discs"]>) => setConfig({ ...config, discs: { ...config.discs, ...patch } });
  return (
    <section className="card">
      <p className="hint">DVDs and Blu-rays from the disc drive.</p>
      <label className="toggle">
        <input type="checkbox" checked={config.discs.enabled} onChange={(e) => setDiscs({ enabled: e.target.checked })} />
        <span>
          Allow discs
          <small>When off, the disc tile is shown greyed out and can't be started.</small>
        </span>
      </label>
      <label className="toggle">
        <input
          type="checkbox"
          checked={config.discs.allow_disc_menu}
          disabled={!config.discs.enabled}
          onChange={(e) => setDiscs({ allow_disc_menu: e.target.checked })}
        />
        <span>
          Offer "Disc menu"
          <small>Starts a disc like a normal player, with its own menus, trailers and extras. When off, only the main movie can be played.</small>
        </span>
      </label>
      <LanguageList
        title="Audio language"
        hint="The first language the disc or video has is used."
        value={config.discs.audio_languages}
        onChange={(audio_languages) => setDiscs({ audio_languages })}
        emptyText="Disc default"
      />
      <LanguageList
        title="Subtitles"
        hint="Leave empty for no subtitles."
        value={config.discs.subtitle_languages}
        onChange={(subtitle_languages) => setDiscs({ subtitle_languages })}
        emptyText="No subtitles"
      />
    </section>
  );
}

// ---------------------------------------------------------------------------
// Parental control

const minutesText = (secs: number) => {
  const m = Math.max(0, Math.round(secs / 60));
  return m >= 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m} min`;
};

function RemoteTab(props: { status: Status | null; reload: () => void; setNotice: (n: Notice) => void }) {
  const { status } = props;
  const [busy, setBusy] = useState(false);
  const calibrate = async () => {
    setBusy(true);
    try {
      await api("POST", "/api/remote/calibrate");
      props.setNotice({ kind: "ok", text: "The remote setup is shown on the TV now. Press the buttons it asks for." });
      setTimeout(props.reload, 3000);
    } catch (e) {
      props.setNotice({ kind: "error", text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  if (!status) return <section className="card">Loading…</section>;
  if (!status.running) {
    return (
      <section className="card">
        <p>The media center is not running, so the remote can't be set up right now.</p>
      </section>
    );
  }
  const remote = status.remote;
  return (
    <>
      <section className="card">
        <h2>Remote control</h2>
        <p className="hint">
          Arrow keys, OK as a click and Back as a right click work with most remotes right away. The setup
          learns the other buttons (OK outside pointer mode, home, play/pause, next, previous, volume up / down, mute): the TV asks for
          one button after the other; a button the remote doesn't have is skipped after 10 seconds.
        </p>
        <p className="hint">
          <strong>Switch the remote's mouse / pointer mode off before the setup.</strong> In that mode many
          remotes send different buttons (clicks instead of OK, other media keys), so the setup would learn the
          wrong ones.
        </p>
        {remote && remote.devices.length > 0 ? (
          <p>
            <Icon name="circle-check" /> Read directly: {remote.devices.join(", ")}
          </p>
        ) : (
          <div className="banner warn">
            The media center can't read the remote directly yet, so some buttons (e.g. OK outside pointer mode)
            can't work. On the media center computer, run <code className="path">scripts/remote-access.sh</code>{" "}
            once and choose the remote (it needs an administrator password).
          </div>
        )}
        <button className="primary" disabled={busy} onClick={calibrate}>
          <Icon name="device-remote" /> Set up the remote on the TV
        </button>
      </section>
      {remote?.calibrated && (
        <section className="card">
          <h2>Learned buttons</h2>
          <table className="buttons">
            <tbody>
              {Object.entries(remote.buttons).map(([label, text]) => (
                <tr key={label}>
                  <th>{label}</th>
                  <td>{text}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}
    </>
  );
}

/** Unlock choices of the Status tab: minutes, label (as on the TV's lock screen). */
const UNLOCK_CHOICES: [number, string][] = [
  [15, "15 min"],
  [30, "30 min"],
  [45, "45 min"],
  [60, "1 hour"],
  [120, "2 hours"],
];

function StatusTab(props: {
  status: Status | null;
  reload: () => void;
  setNotice: (n: Notice) => void;
  pinSet: boolean;
  screen: HomeScreen;
  saved: boolean;
  config: Config;
}) {
  const { status, screen, config } = props;
  const [busy, setBusy] = useState(false);
  const act = async (path: string, body?: unknown, text = "Done.") => {
    setBusy(true);
    try {
      await api("POST", path, { ...(body as object | undefined), home_screen: screen.id });
      props.setNotice({ kind: "ok", text });
      props.reload();
    } catch (e) {
      props.setNotice({ kind: "error", text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  if (!props.saved) {
    return (
      <section className="card">
        <p>"{screen.name}" isn't saved yet. Click "Save and apply" on one of its tabs first.</p>
      </section>
    );
  }
  if (!status) return <section className="card">Loading…</section>;
  if (!status.running) {
    return (
      <section className="card">
        <p>The media center is not running, so its state can't be shown or changed right now.</p>
      </section>
    );
  }
  const onTv = status.activeHomeScreen === screen.id;
  const tvName = config.home_screens.find((s) => s.id === status.activeHomeScreen)?.name;
  const unlockedUntil = status.unlockedUntil ? new Date(status.unlockedUntil * 1000) : null;
  const unlockActive = !status.locked && unlockedUntil !== null && unlockedUntil > new Date();
  return (
    <>
      {config.home_screens.length > 1 && (
        <section className="card">
          <h2>On the TV</h2>
          <p className="hint">
            {onTv ? `"${screen.name}" is shown on the TV now.` : `The TV shows "${tvName ?? "another home screen"}" now.`}
          </p>
          {!onTv && (
            <button disabled={busy} onClick={() => act("/api/home-screen", undefined, `The TV shows "${screen.name}" now.`)}>
              Show "{screen.name}" on the TV
            </button>
          )}
        </section>
      )}
      <section className={`card state ${status.locked ? "is-locked" : "is-open"}`}>
        <div className="state-head">
          <Icon name={status.locked ? "lock" : "lock-open"} size={32} />
          <div>
            <h2>{status.locked ? "Locked" : "Unlocked"}</h2>
            <p className="hint" style={{ margin: 0 }}>
              {status.locked
                ? status.lockReason
                : status.remainingSecs != null
                  ? `${minutesText(status.remainingSecs)} left`
                  : "No limit right now"}
              {unlockActive
                ? ` · unlocked until ${unlockedUntil.toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}`
                : ""}
            </p>
          </div>
        </div>
        <p style={{ margin: "14px 0 0" }}>
          <Icon name="clock" size={16} /> Used today: <strong>{minutesText(status.usedTodaySecs ?? 0)}</strong>
        </p>
      </section>
      <section className="card">
        <h2>Unlock</h2>
        <p className="hint">Lifts all time limits (and a lock) for this time.</p>
        <div className="row">
          {UNLOCK_CHOICES.map(([minutes, label]) => (
            <button key={minutes} disabled={busy} onClick={() => act("/api/unlock", { minutes }, `Unlocked for ${label}.`)}>
              {label}
            </button>
          ))}
          <button disabled={busy} onClick={() => act("/api/unlock", { rest_of_day: true }, "Unlocked for the rest of today.")}>Rest of today</button>
        </div>
      </section>
      {unlockActive && (
        <section className="card">
          <h2>End unlock</h2>
          <p className="hint">
            Removes the remaining unlock time: the time limits apply again right away. If today's time is already
            used up, or the unlock was given while you had locked it, the media center locks.
          </p>
          <button disabled={busy} onClick={() => act("/api/unlock/end", undefined, "Unlock ended.")}>
            <Icon name="hourglass" size={16} /> End unlock
          </button>
        </section>
      )}
      <section className="card">
        <h2>Lock now</h2>
        <p className="hint">
          Stops what's playing and shows the lock screen.{" "}
          {props.pinSet ? "It can be unlocked with the PIN or here." : "Without a PIN it can only be unlocked here."}
        </p>
        <button disabled={busy} onClick={() => act("/api/lock", undefined, "Locked.")}>
          <Icon name="lock" size={16} /> Lock now
        </button>
      </section>
    </>
  );
}

const CATEGORY_LABELS: Record<string, string> = {
  disc: "Discs",
  video: "Videos",
  music: "Music",
  pictures: "Pictures",
  website: "Websites",
  game: "Games",
  program: "Programs",
  emulator: "Emulators",
  tv: "TV",
  radio: "Radio",
  airplay: "AirPlay",
};
const clock = (unix: number) => new Date(unix * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

/** Used time, down to minutes (at least "1 min", so short uses don't read as nothing). */
const usedText = (secs: number) => minutesText(Math.max(60, secs));

function UsageTab(props: ConfigProps & { setNotice: (n: Notice) => void }) {
  const { config, setConfig, setNotice } = props;
  const stats = config.statistics;
  const set = (patch: Partial<Config["statistics"]>) => setConfig({ ...config, statistics: { ...stats, ...patch } });
  const [days, setDays] = useState(7);
  const [filter, setFilter] = useState("all");
  const [entries, setEntries] = useState<UsageEntry[] | null>(null);

  const load = useCallback(() => {
    api<{ entries: UsageEntry[] }>("GET", `/api/statistics?days=${days}`)
      .then((r) => setEntries(r.entries))
      .catch((e) => setNotice({ kind: "error", text: (e as Error).message }));
  }, [days, setNotice]);
  useEffect(load, [load]);

  const deleteAll = async () => {
    if (!confirm("Delete all collected usage statistics?")) return;
    try {
      await api("DELETE", "/api/statistics");
      setNotice({ kind: "ok", text: "All usage statistics are deleted." });
      load();
    } catch (e) {
      setNotice({ kind: "error", text: (e as Error).message });
    }
  };

  const screenName = (id: string) => config.home_screens.find((s) => s.id === id)?.name ?? id;
  const summaries = summarize(entries ?? [], filter === "all" ? undefined : filter);

  return (
    <>
      <section className="card">
        <label className="toggle">
          <input type="checkbox" checked={stats.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
          <span>
            Collect usage statistics
            <small>
              The media center notes on which day, from when to when, which video, TV channel, music, radio station, website, disc, game, emulator, program or AirPlay device was
              used. Everything stays on this computer.
            </small>
          </span>
        </label>
        <label className="field inline" style={{ marginTop: 10 }}>
          <span>Delete statistics older than</span>
          <input
            type="number"
            min={1}
            max={MAX_KEEP_DAYS}
            value={stats.keep_days}
            disabled={!stats.enabled}
            onChange={(e) => set({ keep_days: Math.min(MAX_KEEP_DAYS, Math.max(1, Math.round(Number(e.target.value) || 1))) })}
          />
          <small className="hint">days (checked when the media center starts or is unlocked)</small>
        </label>
      </section>
      <section className="card">
        <div className="row" style={{ marginBottom: 10 }}>
          <select aria-label="Period" value={days} onChange={(e) => setDays(Number(e.target.value))}>
            <option value={1}>Today</option>
            <option value={7}>Last 7 days</option>
            <option value={30}>Last 30 days</option>
            <option value={366}>Last year</option>
          </select>
          {config.home_screens.length > 1 && (
            <select aria-label="Home screen" value={filter} onChange={(e) => setFilter(e.target.value)}>
              <option value="all">All home screens</option>
              {config.home_screens.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name}
                </option>
              ))}
            </select>
          )}
          <button disabled={!entries?.length} onClick={deleteAll}>
            <Icon name="trash" size={16} /> Delete all
          </button>
        </div>
        {entries === null && <p className="hint">Loading…</p>}
        {entries !== null && summaries.length === 0 && <p className="hint">Nothing recorded in this period.</p>}
        {summaries.map((d) => (
          <div key={d.day} className="usage-day">
            <h3>
              {formatDate(d.day)} <small>{usedText(d.secs)}</small>
            </h3>
            {d.categories.map((c) => (
              <details key={c.category} className="usage-category">
                <summary>
                  <span>{CATEGORY_LABELS[c.category]}</span>
                  <small>{usedText(c.secs)}</small>
                </summary>
                <ul>
                  {[...c.entries].reverse().map((e) => (
                    <li key={`${e.from}-${e.item}-${e.detail}`}>
                      <span className="usage-time">
                        {clock(e.from)}–{clock(e.until)}
                      </span>
                      <span className="usage-what">
                        {e.item}
                        {e.detail && <small>{e.detail}</small>}
                      </span>
                      {config.home_screens.length > 1 && <small className="usage-screen">{screenName(e.home_screen)}</small>}
                    </li>
                  ))}
                </ul>
              </details>
            ))}
          </div>
        ))}
      </section>
    </>
  );
}

const DAY_NAMES: Record<Weekday, string> = { mon: "Mon", tue: "Tue", wed: "Wed", thu: "Thu", fri: "Fri", sat: "Sat", sun: "Sun" };

const isoDate = (d: Date) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
const todayIso = () => isoDate(new Date());
const mondayIso = () => {
  const d = new Date();
  d.setDate(d.getDate() - ((d.getDay() + 6) % 7));
  return isoDate(d);
};
const formatDate = (iso: string) =>
  new Date(`${iso}T12:00:00`).toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" });

/** Expired "today" / "this week" rules don't apply any more. */
function expired(scope: Scope): boolean {
  if (scope.kind === "today") return scope.date < todayIso();
  if (scope.kind === "this_week") return scope.week_of < mondayIso();
  return false;
}

function scopeFor(kind: Scope["kind"]): Scope {
  switch (kind) {
    case "today":
      return { kind, date: todayIso() };
    case "this_week":
      return { kind, week_of: mondayIso() };
    case "weekdays":
      return { kind, days: ["mon", "tue", "wed", "thu", "fri"] };
    default:
      return { kind: "every_day" };
  }
}

/** Does a scope apply to today? */
function appliesToday(scope: Scope): boolean {
  switch (scope.kind) {
    case "today":
      return scope.date === todayIso();
    case "weekdays":
      return scope.days.includes(WEEKDAYS[(new Date().getDay() + 6) % 7]!);
    case "this_week":
      return scope.week_of === mondayIso();
    default:
      return true;
  }
}

function UsageSummary({ status }: { status: Status | null }) {
  if (!status?.running) {
    return (
      <section className="card">
        <p className="hint" style={{ margin: 0 }}>Usage is shown while the media center is running.</p>
      </section>
    );
  }
  return (
    <section className="card usage">
      <div>
        <span className="hint">Used today</span>
        <strong>{minutesText(status.usedTodaySecs ?? 0)}</strong>
      </div>
      <div>
        <span className="hint">Used this week</span>
        <strong>{minutesText(status.usedWeekSecs ?? 0)}</strong>
      </div>
      <div>
        <span className="hint">{status.locked ? "Status" : "Left right now"}</span>
        <strong>
          {status.locked ? "Locked" : status.remainingSecs != null ? minutesText(status.remainingSecs) : "No limit"}
        </strong>
      </div>
    </section>
  );
}

/** "35 of 60 min used" with a bar, for a budget that applies today / this week. */
function BudgetUsage({ rule, status }: { rule: Extract<LimitRule, { type: "budget" }>; status: Status | null }) {
  if (!status?.running || !appliesToday(rule.scope)) return null;
  const week = rule.scope.kind === "this_week";
  const used = (week ? status.usedWeekSecs : status.usedTodaySecs) ?? 0;
  const share = Math.min(1, used / (rule.minutes * 60));
  return (
    <div className="budget-usage">
      <div className="bar">
        <div className={share >= 1 ? "full" : ""} style={{ width: `${share * 100}%` }} />
      </div>
      <span className="hint" style={{ margin: 0 }}>
        {week ? "This week" : "Today"}: {minutesText(used)} of {minutesText(rule.minutes * 60)} used
      </span>
    </div>
  );
}

function LimitsTab({
  limits,
  onChange,
  status,
}: {
  limits: LimitRule[];
  onChange: (l: LimitRule[]) => void;
  status: Status | null;
}) {
  const update = (i: number, rule: LimitRule) => onChange(limits.map((r, j) => (j === i ? rule : r)));
  return (
    <>
      <UsageSummary status={status} />
      <section className="card">
        <p className="hint" style={{ margin: 0 }}>
          When a limit is reached, the media center stops what's playing and locks. It can be unlocked with the
          PIN or on the Status tab. Time only counts while something is used. If several rules apply to a day, the
          most specific wins: <em>today</em> before <em>weekdays</em> before <em>this week</em> before{" "}
          <em>every day</em>. A <em>this week</em> time budget counts the whole week.
        </p>
      </section>
      {limits.length === 0 && (
        <section className="card">
          <p style={{ margin: 0 }}>No limits: the media center can be used any time.</p>
        </section>
      )}
      {limits.map((rule, i) => (
        <LimitEditor
          key={i}
          rule={rule}
          status={status}
          onChange={(r) => update(i, r)}
          onRemove={() => onChange(limits.filter((_, j) => j !== i))}
        />
      ))}
      <div className="row" style={{ marginBottom: 16 }}>
        <button onClick={() => onChange([...limits, { type: "budget", minutes: 60, scope: { kind: "every_day" } }])}>
          <Icon name="hourglass" size={16} /> Add time budget
        </button>
        <button onClick={() => onChange([...limits, { type: "window", from: "14:00", until: "19:00", scope: { kind: "every_day" } }])}>
          <Icon name="clock" size={16} /> Add time window
        </button>
      </div>
    </>
  );
}

function LimitEditor(props: {
  rule: LimitRule;
  status: Status | null;
  onChange: (r: LimitRule) => void;
  onRemove: () => void;
}) {
  const { rule, onChange } = props;
  const scope = rule.scope;
  const setScope = (s: Scope) => onChange({ ...rule, scope: s });
  const old = expired(scope);
  return (
    <section className={`card limit ${old ? "expired" : ""}`}>
      <div className="row" style={{ justifyContent: "space-between" }}>
        <strong>
          <Icon name={rule.type === "budget" ? "hourglass" : "clock"} size={18} />{" "}
          {rule.type === "budget" ? "Time budget" : "Time window"}
          {old && <span className="badge">expired</span>}
        </strong>
        <button className="small" onClick={props.onRemove} aria-label="Remove rule">
          <Icon name="trash" size={16} /> Remove
        </button>
      </div>

      {rule.type === "budget" ? (
        <label className="field inline">
          <span>Minutes</span>
          <input
            type="number"
            min={1}
            max={scope.kind === "this_week" ? 10080 : 1440}
            value={rule.minutes}
            onChange={(e) => onChange({ ...rule, minutes: Math.max(1, Math.round(Number(e.target.value) || 1)) })}
          />
          <small className="hint">{scope.kind === "this_week" ? "for the whole week" : "per day"}</small>
        </label>
      ) : (
        <div className="row">
          <label className="check">
            <input
              type="checkbox"
              checked={rule.from !== undefined}
              onChange={(e) => {
                const { from: _from, ...rest } = rule;
                onChange(e.target.checked ? { ...rest, from: "14:00" } : rest);
              }}
            />{" "}
            From
          </label>
          <input
            type="time"
            value={rule.from ?? ""}
            disabled={rule.from === undefined}
            onChange={(e) => e.target.value && onChange({ ...rule, from: e.target.value })}
          />
          <span>until</span>
          <input type="time" value={rule.until} onChange={(e) => e.target.value && onChange({ ...rule, until: e.target.value })} />
        </div>
      )}

      <div className="row" style={{ marginTop: 10 }}>
        <span>Applies</span>
        <select value={scope.kind} onChange={(e) => setScope(scopeFor(e.target.value as Scope["kind"]))}>
          <option value="today">today</option>
          <option value="weekdays">on specific weekdays</option>
          <option value="this_week">this week</option>
          <option value="every_day">every day</option>
        </select>
        {scope.kind === "today" && <span className="hint" style={{ margin: 0 }}>({formatDate(scope.date)})</span>}
        {scope.kind === "this_week" && (
          <span className="hint" style={{ margin: 0 }}>(week from {formatDate(scope.week_of)})</span>
        )}
        {old && (
          <button className="small" onClick={() => setScope(scopeFor(scope.kind))}>
            Use for {scope.kind === "today" ? "today" : "this week"}
          </button>
        )}
      </div>
      {rule.type === "budget" && <BudgetUsage rule={rule} status={props.status} />}
      {scope.kind === "weekdays" && (
        <div className="row days">
          {WEEKDAYS.map((d) => (
            <label key={d} className={`day ${scope.days.includes(d) ? "on" : ""}`}>
              <input
                type="checkbox"
                checked={scope.days.includes(d)}
                onChange={(e) => {
                  const days = e.target.checked
                    ? WEEKDAYS.filter((x) => x === d || scope.days.includes(x))
                    : scope.days.filter((x) => x !== d);
                  setScope({ kind: "weekdays", days });
                }}
              />
              {DAY_NAMES[d]}
            </label>
          ))}
        </div>
      )}
    </section>
  );
}

// ---------------------------------------------------------------------------
// PIN

function PinTab(props: {
  pinSet: boolean;
  autoSubmit: boolean;
  doubling: boolean;
  onDoubling: (v: boolean) => void;
  onPinChanged: (text: string) => Promise<void>;
  setNotice: (n: Notice) => void;
}) {
  const [pin, setPin] = useState("");
  const [repeat, setRepeat] = useState("");
  const [busy, setBusy] = useState(false);
  const valid = /^\d{4,8}$/.test(pin);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pin !== repeat) return props.setNotice({ kind: "error", text: "The PINs don't match." });
    setBusy(true);
    try {
      await api("POST", "/api/pin", { pin });
      setPin("");
      setRepeat("");
      await props.onPinChanged(props.pinSet ? "PIN changed." : "PIN set.");
    } catch (err) {
      props.setNotice({ kind: "error", text: (err as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    setBusy(true);
    try {
      await api("DELETE", "/api/pin");
      await props.onPinChanged("PIN removed.");
    } catch (err) {
      props.setNotice({ kind: "error", text: (err as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const digits = (v: string) => v.replace(/\D/g, "").slice(0, 8);
  return (
    <>
      <section className="card">
        <h2>{props.pinSet ? "Change the PIN" : "Set a PIN"}</h2>
        <p className="hint">
          {props.pinSet ? (
            <>
              <Icon name="circle-check" size={16} /> A PIN is set. It unlocks the media center when the time is up, and
              enables the lock button on the home screen.
            </>
          ) : (
            "With a PIN, the media center can be unlocked on the TV when the time is up, and the lock button appears on the home screen."
          )}
        </p>
        {props.pinSet && !props.autoSubmit && (
          <div className="banner warn">
            This PIN was set before its number of digits was stored, so the media center needs OK after entering it.
            Set the PIN once more (the same digits are fine) and it is checked as soon as the last digit is entered.
          </div>
        )}
        <form onSubmit={submit}>
          <div className="row">
            <label className="field" style={{ flex: 1 }}>
              <span>New PIN (4 to 8 digits)</span>
              <input type="password" inputMode="numeric" autoComplete="new-password" value={pin} onChange={(e) => setPin(digits(e.target.value))} />
            </label>
            <label className="field" style={{ flex: 1 }}>
              <span>Repeat PIN</span>
              <input type="password" inputMode="numeric" autoComplete="new-password" value={repeat} onChange={(e) => setRepeat(digits(e.target.value))} />
            </label>
          </div>
          <div className="row">
            <button className="primary" disabled={busy || !valid || !repeat}>{props.pinSet ? "Change PIN" : "Set PIN"}</button>
            {props.pinSet && (
              <button type="button" disabled={busy} onClick={remove}>
                <Icon name="trash" size={16} /> Remove PIN
              </button>
            )}
          </div>
        </form>
      </section>
      <section className="card">
        <h2>Wrong PIN</h2>
        <label className="toggle">
          <input type="checkbox" checked={props.doubling} onChange={(e) => props.onDoubling(e.target.checked)} />
          <span>
            Double the waiting time after each wrong PIN
            <small>
              After a wrong PIN the next try is possible after 5 seconds. With this option the waiting time doubles
              each time: 5 s, 10 s, 20 s, 40 s … (at most 1 hour).
            </small>
          </span>
        </label>
      </section>
    </>
  );
}

function LanguageList(props: {
  title: string;
  hint: string;
  value: string[];
  emptyText: string;
  onChange: (value: string[]) => void;
}) {
  const { value, onChange } = props;
  const available = LANGUAGES.filter(([code]) => !value.includes(code));
  const [pick, setPick] = useState("");

  const move = (i: number, delta: number) => {
    const next = [...value];
    const j = i + delta;
    [next[i], next[j]] = [next[j]!, next[i]!];
    onChange(next);
  };

  return (
    <div className="languages">
      <strong>{props.title}</strong>
      <div className="hint" style={{ marginBottom: 0 }}>{props.hint}</div>
      {value.length === 0 ? (
        <p style={{ margin: "8px 0" }}>{props.emptyText}</p>
      ) : (
        <ol>
          {value.map((code, i) => (
            <li key={code}>
              {languageName(code)}
              <span className="actions">
                <button className="small" disabled={i === 0} onClick={() => move(i, -1)} aria-label="Move up">↑</button>
                <button className="small" disabled={i === value.length - 1} onClick={() => move(i, 1)} aria-label="Move down">↓</button>
                <button className="small" onClick={() => onChange(value.filter((c) => c !== code))} aria-label="Remove">✕</button>
              </span>
            </li>
          ))}
        </ol>
      )}
      <div className="add-language">
        <select value={pick} onChange={(e) => setPick(e.target.value)}>
          <option value="">Add a language…</option>
          {available.map(([code, name]) => (
            <option key={code} value={code}>{name}</option>
          ))}
        </select>
        <button
          disabled={!pick}
          onClick={() => {
            onChange([...value, pick]);
            setPick("");
          }}
        >
          Add
        </button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Folders

function newFolderId(name: string, taken: string[]): string {
  const slug = name.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 30) || "folder";
  let id = slug;
  while (taken.includes(id)) id = `${slug}-${Math.random().toString(36).slice(2, 6)}`;
  return id;
}

function FoldersSection(props: { folders: FolderSettings[]; allIds: string[]; onChange: (folders: FolderSettings[]) => void }) {
  const { folders, onChange } = props;
  const [picking, setPicking] = useState<number | "new" | null>(null);

  const update = (i: number, patch: Partial<FolderSettings>) =>
    onChange(folders.map((f, j) => (j === i ? { ...f, ...patch } : f)));

  const clone = (i: number) => {
    const source = folders[i]!;
    const name = `${source.name.slice(0, 53)} (copy)`;
    const taken = [...props.allIds, ...folders.map((f) => f.id)];
    onChange([...folders.slice(0, i + 1), { ...source, id: newFolderId(name, taken), name }, ...folders.slice(i + 1)]);
  };

  const move = (i: number, by: number) => {
    const next = [...folders];
    const [folder] = next.splice(i, 1);
    next.splice(i + by, 0, folder!);
    onChange(next);
    setPicking(null);
  };

  const picked = (path: string) => {
    if (picking === "new") {
      const base = path === "/" ? "Computer" : path.split("/").pop()!;
      const name = base.slice(0, 60);
      onChange([
        ...folders,
        { id: newFolderId(name, props.allIds), name, path, video: true, audio: true, images: true, remember_recent: true },
      ]);
    } else if (typeof picking === "number") {
      update(picking, { path });
    }
    setPicking(null);
  };

  return (
    <section className="card">
      <p className="hint">
        Folders appear as tiles on the media center and can be browsed there. Only videos, music and
        pictures are shown. curator only reads them — it never changes, moves or deletes files.
      </p>
      {folders.length === 0 && <p>No folders yet.</p>}
      {folders.map((folder, i) => (
        <FolderEditor
          key={folder.id}
          folder={folder}
          onChange={(patch) => update(i, patch)}
          onRemove={() => onChange(folders.filter((_, j) => j !== i))}
          onPick={() => setPicking(i)}
          onClone={folders.length < 50 ? () => clone(i) : undefined}
          onUp={i > 0 ? () => move(i, -1) : undefined}
          onDown={i + 1 < folders.length ? () => move(i, 1) : undefined}
        />
      ))}
      {picking !== null ? (
        <FolderPicker
          start={typeof picking === "number" ? folders[picking]?.path : undefined}
          onPick={picked}
          onCancel={() => setPicking(null)}
        />
      ) : (
        folders.length < 50 && <button onClick={() => setPicking("new")}>Add folder…</button>
      )}
    </section>
  );
}

/** The picture viewer's slideshow (`slideshow` of the home screen). */
function SlideshowCard({ config, setConfig }: ScreenProps) {
  const show = config.slideshow;
  const set = (patch: Partial<HomeScreen["slideshow"]>) => setConfig({ ...config, slideshow: { ...show, ...patch } });
  const timed = show.interval_secs > 0;
  return (
    <section className="card">
      <h3>Slideshow</h3>
      <p className="hint">
        On the TV, hold OK on a picture and choose "Slideshow from here", or press Play/Pause while a picture is shown.
        Pictures can also be starred there: starred videos, music and pictures appear under "Favorites", the first tile of
        the folders row.
      </p>
      <label className="toggle">
        <input type="checkbox" checked={timed} onChange={(e) => set({ interval_secs: e.target.checked ? 8 : 0 })} />
        <span>
          Next picture automatically
          <small>When off, the next picture comes with the remote (OK or →). Play/Pause pauses a timed slideshow.</small>
        </span>
      </label>
      <label className="field inline">
        <span>Seconds per picture</span>
        <input
          type="number"
          min={SLIDESHOW_MIN_SECS}
          max={SLIDESHOW_MAX_SECS}
          value={timed ? show.interval_secs : 8}
          disabled={!timed}
          onChange={(e) =>
            set({ interval_secs: Math.min(SLIDESHOW_MAX_SECS, Math.max(SLIDESHOW_MIN_SECS, Math.round(Number(e.target.value) || 8))) })
          }
        />
      </label>
      <label className="toggle">
        <input type="checkbox" checked={show.endless} onChange={(e) => set({ endless: e.target.checked })} />
        <span>
          Endless
          <small>After the last picture the first comes again (and back from the first to the last).</small>
        </span>
      </label>
      <label className="toggle">
        <input type="checkbox" checked={show.shuffle} onChange={(e) => set({ shuffle: e.target.checked })} />
        <span>
          Random order
          <small>Starts with the chosen picture, then the others of the folder in random order.</small>
        </span>
      </label>
      <label className="field">
        <span>Transition</span>
        <select value={show.transition} onChange={(e) => set({ transition: e.target.value as SlideTransition })}>
          <option value="none">None</option>
          <option value="fade">Fade</option>
          <option value="slide">Vertical move</option>
        </select>
      </label>
      <label className="toggle">
        <input type="checkbox" checked={show.ken_burns} onChange={(e) => set({ ken_burns: e.target.checked })} />
        <span>
          Ken Burns effect
          <small>Slowly zooms and pans over each picture.</small>
        </span>
      </label>
    </section>
  );
}

/** Does this folder exist and can it be read? An error text if not. */
async function folderProblem(path: string): Promise<string | null> {
  const res = await fetch(`/api/browse?path=${encodeURIComponent(path)}`);
  if (res.ok) return null;
  const data = await res.json().catch(() => ({}));
  return data.error ?? "This folder can't be read.";
}

/** What was typed as a path, without trailing slashes. */
const cleanPath = (typed: string) => typed.trim().replace(/\/+$/, "") || (typed.trim() ? "/" : "");

function FolderEditor(props: {
  folder: FolderSettings;
  onChange: (patch: Partial<FolderSettings>) => void;
  onRemove: () => void;
  onPick: () => void;
  onClone?: () => void;
  onUp?: () => void;
  onDown?: () => void;
}) {
  const { folder, onChange } = props;
  const nothing = !folder.video && !folder.audio && !folder.images;
  const [typed, setTyped] = useState(folder.path);
  const [pathError, setPathError] = useState<string | null>(null);
  useEffect(() => setTyped(folder.path), [folder.path]);

  /** A typed path counts only if it can be read; otherwise the previous one comes back. */
  const applyPath = async () => {
    const path = cleanPath(typed);
    if (path === folder.path) {
      setTyped(folder.path);
      return;
    }
    const problem = await folderProblem(path);
    if (problem) {
      setTyped(folder.path);
      setPathError(`${path}: ${problem} The previous folder is kept.`);
    } else {
      setPathError(null);
      onChange({ path });
    }
  };

  return (
    <div className="folder">
      <div className="row name-row">
        <label className="field">
          <span>Name on the tile</span>
          <input
            type="text"
            maxLength={60}
            value={folder.name}
            onChange={(e) => onChange({ name: e.target.value })}
            onBlur={() => onChange({ name: folder.name.trim().replace(/\p{Cc}/gu, "") })}
          />
        </label>
        <button disabled={!props.onUp} onClick={props.onUp} aria-label={`Move ${folder.name} up`}>↑</button>
        <button disabled={!props.onDown} onClick={props.onDown} aria-label={`Move ${folder.name} down`}>↓</button>
        <button disabled={!props.onClone} onClick={props.onClone} aria-label={`Clone ${folder.name}`}>Clone</button>
        <button onClick={props.onRemove} aria-label={`Remove ${folder.name}`}>Remove</button>
      </div>
      <div className="row" style={{ marginBottom: 8 }}>
        <input
          type="text"
          aria-label="Path"
          style={{ flex: 1, minWidth: 0, width: "auto" }}
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
          onBlur={() => void applyPath()}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
          }}
        />
        <button className="small" onClick={props.onPick}>Change…</button>
      </div>
      {pathError && <div className="banner error">{pathError}</div>}
      <div className="row kinds">
        {(
          [
            ["video", "Videos"],
            ["audio", "Music"],
            ["images", "Pictures"],
          ] as const
        ).map(([key, label]) => (
          <label key={key} className="check">
            <input type="checkbox" checked={folder[key]} onChange={(e) => onChange({ [key]: e.target.checked })} /> {label}
          </label>
        ))}
      </div>
      <label className="check" style={{ display: "block", marginTop: 6 }}>
        <input type="checkbox" checked={folder.remember_recent} onChange={(e) => onChange({ remember_recent: e.target.checked })} /> Remember the files played last
      </label>
      {nothing && <div className="banner warn">Choose at least one kind of file to show.</div>}
    </div>
  );
}

function FolderPicker(props: { start?: string; files?: "dos" | "snes"; noFolders?: boolean; onPick: (path: string) => void; onCancel: () => void }) {
  const [listing, setListing] = useState<{ path: string; parent: string | null; dirs: string[]; files?: string[]; error?: string } | null>(null);

  const [typed, setTyped] = useState("");
  const [typedError, setTypedError] = useState<string | null>(null);

  const open = useCallback(async (path?: string) => {
    const params = new URLSearchParams();
    if (path) params.set("path", path);
    if (props.files) params.set("files", props.files);
    const query = params.size > 0 ? `?${params}` : "";
    const res = await fetch(`/api/browse${query}`);
    const data = await res.json();
    if (res.ok) setListing(data);
    else setListing({ path: data.path ?? path ?? "/", parent: data.parent ?? null, dirs: [], error: data.error });
  }, [props.files]);

  useEffect(() => {
    open(props.start);
  }, [open, props.start]);

  useEffect(() => setTyped(listing?.path ?? ""), [listing?.path]);

  /** Go to a typed folder; if it can't be read, stay here and bring the path back. */
  const goToTyped = async () => {
    if (!listing) return;
    const path = cleanPath(typed);
    if (path === listing.path) {
      setTyped(listing.path);
      return;
    }
    const problem = await folderProblem(path);
    if (problem) {
      setTyped(listing.path);
      setTypedError(`${path}: ${problem}`);
    } else {
      setTypedError(null);
      void open(path);
    }
  };

  if (!listing) return null;
  const child = (name: string) => (listing.path === "/" ? `/${name}` : `${listing.path}/${name}`);

  return (
    <div className="picker">
      <div className="row" style={{ justifyContent: "space-between" }}>
        <input
          type="text"
          aria-label="Folder"
          style={{ flex: 1, minWidth: 0, width: "auto" }}
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
          onBlur={() => void goToTyped()}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
          }}
        />
        <button className="small" disabled={listing.parent === null} onClick={() => open(listing.parent ?? "/")}>↑ Up</button>
      </div>
      {typedError && <div className="banner error" style={{ marginTop: 8 }}>{typedError}</div>}
      {listing.error && <div className="banner error" style={{ marginTop: 8 }}>{listing.error}</div>}
      <ul className="dirs">
        {listing.dirs.length === 0 && (listing.files?.length ?? 0) === 0 && !listing.error && <li className="hint">No subfolders</li>}
        {listing.dirs.map((d) => (
          <li key={d}>
            <button className="link" onClick={() => open(child(d))}>📁 {d}</button>
          </li>
        ))}
        {listing.files?.map((f) => (
          <li key={f}>
            <button className="link" onClick={() => props.onPick(child(f))}>📄 {f}</button>
          </li>
        ))}
      </ul>
      <div className="row">
        {!props.noFolders && (
          <button className="primary" disabled={!!listing.error} onClick={() => props.onPick(listing.path)}>
            Use this folder
          </button>
        )}
        <button onClick={props.onCancel}>Cancel</button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Websites

function WebsitesSection(props: { websites: WebsiteSettings[]; allIds: string[]; onChange: (websites: WebsiteSettings[]) => void }) {
  const { websites, onChange } = props;
  const update = (i: number, patch: Partial<WebsiteSettings>) =>
    onChange(websites.map((w, j) => (j === i ? { ...w, ...patch } : w)));

  const add = () => {
    const taken = props.allIds;
    let id = "website";
    for (let n = 2; taken.includes(id); n++) id = `website-${n}`;
    onChange([...websites, { id, name: "", url: "https://", allow_subdomains: true, show_logo: true }]);
  };

  return (
    <section className="card">
      <p className="hint">
        Websites open full screen without an address bar. Children can only open pages of the website's
        domain; pictures, videos and players from other addresses (e.g. CDNs) still load. Closing: the ✕
        button, or holding Esc for 3 seconds.
      </p>
      {websites.length === 0 && <p>No websites yet.</p>}
      {websites.map((site, i) => (
        <WebsiteEditor
          key={site.id}
          site={site}
          onChange={(patch) => update(i, patch)}
          onRemove={() => onChange(websites.filter((_, j) => j !== i))}
        />
      ))}
      {websites.length < 50 && <button onClick={add}>Add website</button>}
    </section>
  );
}

const SNES_FILTER_LABELS: Record<SnesFilter, string> = {
  none: "None (sharp pixels)",
  crt_easymode: "CRT Easymode: balanced, the safe choice",
  zfast_crt: "zfast CRT: light, for weak computers",
  crt_geom: "CRT Geom: curved tube, classic look",
  crt_lottes: "CRT Lottes: bright, visible shadow mask",
  crt_royale: "CRT Royale: most realistic, needs a strong graphics card",
};

const SNES_ASPECT_LABELS: Record<SnesAspect, string> = {
  "4_3": "4:3, as on an old TV (recommended)",
  "8_7": "8:7, square pixels",
  fill: "16:9, fill the screen (stretched)",
};

function EmulatorsSection(props: { emulators: EmulatorSettings[]; allIds: string[]; onChange: (emulators: EmulatorSettings[]) => void }) {
  const { emulators, onChange } = props;
  const update = (i: number, emulator: EmulatorSettings) => onChange(emulators.map((e, j) => (j === i ? emulator : e)));
  const [padNote, setPadNote] = useState<{ ok: boolean; text: string } | null>(null);
  const setUpGamepad = async () => {
    try {
      await api("POST", "/api/gamepad/calibrate");
      setPadNote({ ok: true, text: "The gamepad setup is shown on the TV now. Press the buttons it asks for." });
    } catch (e) {
      setPadNote({ ok: false, text: (e as Error).message });
    }
  };
  const add = () => {
    const taken = [...props.allIds, ...emulators.map((e) => e.id)];
    let id = "game";
    for (let n = 2; taken.includes(id); n++) id = `game-${n}`;
    onChange([...emulators, newEmulator(id)]);
  };
  return (
    <section className="card">
      <p className="hint">
        Games in their own row on the TV, always in fullscreen. The remote's return or home button closes them, and so does holding Select + Start on a gamepad for a second.
      </p>
      {emulators.length === 0 && <p>No games yet.</p>}
      {emulators.map((emulator, i) => (
        <EmulatorEditor key={emulator.id} emulator={emulator} onChange={(e) => update(i, e)} onRemove={() => onChange(emulators.filter((_, j) => j !== i))} />
      ))}
      {emulators.length < 50 && <button onClick={add}>Add game</button>}
      <h3>Gamepad buttons for SNES games</h3>
      <p className="hint">
        If a button does the wrong thing in a SNES game, the TV can learn your gamepad: it asks for one button after the other, by position (B is the bottom of the four buttons). A button the gamepad doesn't have is skipped after 10 seconds. This stops whatever is playing.
      </p>
      <button onClick={setUpGamepad}>
        <Icon name="device-gamepad-2" /> Set up a gamepad on the TV
      </button>
      {padNote && <p className={padNote.ok ? "hint" : "banner warn"}>{padNote.text}</p>}
    </section>
  );
}

const TILE_IMAGE_TYPES = ["image/jpeg", "image/png", "image/webp"];

/** A program's / emulator's own picture on its TV tile instead of the icon (box art, a
 * screenshot …): uploaded at once, in the settings after "Save and apply". */
function TileImageField(props: { image: string | undefined; onChange: (image: string | undefined) => void }) {
  const { image } = props;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const upload = async (file: File) => {
    setError(null);
    if (file.size > MAX_WALLPAPER_BYTES) return setError("The picture is too big (at most 10 MB).");
    if (file.size === 0) return setError("The file is empty.");
    setBusy(true);
    try {
      const res = await fetch("/api/tile-image", { method: "POST", headers: { "X-Curator": "1", "Content-Type": "application/octet-stream" }, body: file });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error ?? `Upload failed (${res.status})`);
      props.onChange(data.file);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="field">
      <span>Picture on the tile (optional)</span>
      <div className="wallpaper">
        <div className="wallpaper-preview tile-image">
          {image ? <img key={image} src={`/api/tile-image/${image}`} alt="" /> : <span className="hint">icon</span>}
        </div>
        <div className="row">
          <label className={`upload small${busy ? " busy" : ""}`}>
            <button type="button" className="small" disabled={busy} onClick={(e) => (e.currentTarget.nextElementSibling as HTMLInputElement).click()}>
              {busy ? "Uploading…" : image ? "Choose another picture…" : "Choose a picture…"}
            </button>
            <input
              type="file"
              hidden
              accept={TILE_IMAGE_TYPES.join(",")}
              onChange={(e) => {
                const file = e.target.files?.[0];
                e.target.value = "";
                if (file) void upload(file);
              }}
            />
          </label>
          {image && (
            <button type="button" className="small" disabled={busy} onClick={() => props.onChange(undefined)}>
              <Icon name="trash" size={16} /> Remove
            </button>
          )}
        </div>
      </div>
      <small className="hint">JPEG, PNG or WebP, at most 10 MB, e.g. the game's box or a screenshot. Shown whole above the name; without one, the icon.</small>
      {error && <small className="hint" style={{ color: "var(--err-text)" }}>{error}</small>}
    </div>
  );
}

/** Upload a game file into curator's own folder; `onDone` gets its path there. */
function UploadButton(props: { kind: "dos" | "snes"; onDone: (path: string) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const extensions = props.kind === "dos" ? DOS_UPLOAD_EXTENSIONS : SNES_ROM_EXTENSIONS;
  const upload = async (file: File) => {
    setBusy(true);
    setError(null);
    try {
      const query = new URLSearchParams({ kind: props.kind, name: file.name });
      const res = await fetch(`/api/emulators/upload?${query}`, { method: "POST", headers: { "X-Curator": "1", "Content-Type": "application/octet-stream" }, body: file });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error ?? `Upload failed (${res.status})`);
      props.onDone(data.path);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <label className={`upload small${busy ? " busy" : ""}`} style={{ cursor: "pointer" }}>
        <button type="button" className="small" disabled={busy} onClick={(e) => (e.currentTarget.nextElementSibling as HTMLInputElement).click()}>
          {busy ? "Uploading…" : "Upload…"}
        </button>
        <input
          type="file"
          hidden
          accept={extensions.map((x) => `.${x}`).join(",")}
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void upload(file);
          }}
        />
      </label>
      {error && <small className="hint" style={{ color: "var(--err-text)" }}>{error}</small>}
    </>
  );
}

function EmulatorEditor(props: { emulator: EmulatorSettings; onChange: (e: EmulatorSettings) => void; onRemove: () => void }) {
  const { emulator, onChange } = props;
  const [picking, setPicking] = useState<number | "rom" | null>(null);
  const setDos = (patch: Partial<EmulatorSettings["dos"]>) => onChange({ ...emulator, dos: { ...emulator.dos, ...patch } });
  const setSnes = (patch: Partial<EmulatorSettings["snes"]>) => onChange({ ...emulator, snes: { ...emulator.snes, ...patch } });
  const drives = emulator.dos.drives;
  const setDrive = (i: number, patch: Partial<(typeof drives)[number]>) => setDos({ drives: drives.map((d, j) => (j === i ? { ...d, ...patch } : d)) });
  const addDrive = () => {
    const letter = ["C", "D", "E", "A", "B", ...DOS_DRIVE_LETTERS].find((l) => !drives.some((d) => d.letter === l));
    if (letter) setDos({ drives: [...drives, { letter, path: "" }] });
  };
  const inFolder = (path: string) => (path.includes("/") ? path.slice(0, path.lastIndexOf("/")) || "/" : undefined);
  return (
    <div className="folder">
      <div className="row name-row">
        <label className="field">
          <span>Name on the tile</span>
          <input
            type="text"
            maxLength={60}
            value={emulator.name}
            placeholder="e.g. Space Game"
            onChange={(e) => onChange({ ...emulator, name: e.target.value })}
            onBlur={() => onChange({ ...emulator, name: emulator.name.trim().replace(/\p{Cc}/gu, "") })}
          />
        </label>
        <button onClick={props.onRemove} aria-label={`Remove ${emulator.name || "game"}`}>Remove</button>
      </div>
      <TileImageField
        image={emulator.image}
        onChange={(image) => {
          const { image: _old, ...rest } = emulator;
          onChange(image ? { ...rest, image } : rest);
        }}
      />
      <label className="field">
        <span>System</span>
        <select value={emulator.system} onChange={(e) => onChange({ ...emulator, system: e.target.value as EmulatorSettings["system"] })}>
          <option value="dos">DOS (DOSBox)</option>
          <option value="snes">SNES (Snes9x)</option>
        </select>
      </label>
      {emulator.system === "dos" && (
        <>
          <div className="field">
            <span>Drives</span>
            {drives.map((drive, i) => (
              <div key={i}>
                <div className="row" style={{ marginBottom: 6 }}>
                  <select aria-label="Drive letter" style={{ width: "5em", flex: "none" }} value={drive.letter} onChange={(e) => setDrive(i, { letter: e.target.value })}>
                    {DOS_DRIVE_LETTERS.filter((l) => l === drive.letter || !drives.some((d) => d.letter === l)).map((l) => (
                      <option key={l} value={l}>{l}:</option>
                    ))}
                  </select>
                  <input type="text" style={{ flex: 1, minWidth: 0 }} value={drive.path} placeholder="/home/media/dos/game   or   /home/media/dos/game.zip" onChange={(e) => setDrive(i, { path: e.target.value.trim() })} />
                  <button className="small" onClick={() => setPicking(picking === i ? null : i)}>Choose…</button>
                  <UploadButton kind="dos" onDone={(path) => setDrive(i, { path })} />
                  <button className="small" aria-label={`Remove drive ${drive.letter}`} onClick={() => setDos({ drives: drives.filter((_, j) => j !== i) })}>Remove</button>
                </div>
                {picking === i && (
                  <FolderPicker
                    files="dos"
                    start={inFolder(drive.path)}
                    onPick={(path) => {
                      setDrive(i, { path });
                      setPicking(null);
                    }}
                    onCancel={() => setPicking(null)}
                  />
                )}
              </div>
            ))}
            {drives.length < 8 && <button className="small" onClick={addDrive}>Add drive</button>}
            <small className="hint">
              A folder on this computer, a zip file with the game, or a disk image (.img, .ima, .iso, .cue; chosen here or uploaded). Floppy, hard disk or CD is recognized by itself. Drive Z: belongs to DOSBox. At its first start the game is copied into the media center's own folder and runs from there, so your files are never changed.
            </small>
          </div>
          <label className="field">
            <span>Start automatically (optional)</span>
            <input type="text" value={emulator.dos.autostart} placeholder="GAME\START.EXE" onChange={(e) => setDos({ autostart: e.target.value })} />
            <small className="hint">A file on the first drive (or with its drive, like A:\START.BAT), with options if needed. Empty: the DOS prompt. When the game ends, DOSBox closes.</small>
          </label>
          <label className="field">
            <span>Startup script (optional)</span>
            <textarea rows={3} value={emulator.dos.startup_script} placeholder={"keyb gr\ncycles 3000"} onChange={(e) => setDos({ startup_script: e.target.value.replace(/\r/g, "") })} />
            <small className="hint">DOS commands that run after the drives are mounted and before the game. For a game that runs too fast, try a lower <code>cycles</code> value.</small>
          </label>
          <label className="check">
            <input type="checkbox" checked={emulator.dos.correct_aspect} onChange={(e) => setDos({ correct_aspect: e.target.checked })} /> Correct the picture to 4:3 (recommended)
          </label>
          <label className="check" style={{ display: "block" }}>
            <input type="checkbox" checked={emulator.dos.keep_saves} onChange={(e) => setDos({ keep_saves: e.target.checked })} /> Keep what the game saves
          </label>
          <small className="hint">Off: the game starts fresh from the original every time. DOSBox can't freeze a running game, so only what the game saves itself is kept.</small>
        </>
      )}
      {emulator.system === "snes" && (
        <>
          <div className="field">
            <span>ROM file</span>
            <div className="row">
              <input type="text" style={{ flex: 1, minWidth: 0 }} value={emulator.snes.rom} placeholder="/home/media/snes/game.sfc" onChange={(e) => setSnes({ rom: e.target.value.trim() })} />
              <button className="small" onClick={() => setPicking(picking === "rom" ? null : "rom")}>Choose…</button>
              <UploadButton kind="snes" onDone={(rom) => setSnes({ rom })} />
            </div>
            {picking === "rom" && (
              <FolderPicker
                files="snes"
                noFolders
                start={inFolder(emulator.snes.rom)}
                onPick={(rom) => {
                  setSnes({ rom });
                  setPicking(null);
                }}
                onCancel={() => setPicking(null)}
              />
            )}
          </div>
          <label className="field">
            <span>CRT filter</span>
            <select value={emulator.snes.filter} onChange={(e) => setSnes({ filter: e.target.value as SnesFilter })}>
              {SNES_FILTERS.map((f) => (
                <option key={f} value={f}>{SNES_FILTER_LABELS[f]}</option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>Aspect ratio</span>
            <select value={emulator.snes.aspect} onChange={(e) => setSnes({ aspect: e.target.value as SnesAspect })}>
              {SNES_ASPECTS.map((a) => (
                <option key={a} value={a}>{SNES_ASPECT_LABELS[a]}</option>
              ))}
            </select>
          </label>
          <label className="check">
            <input type="checkbox" checked={emulator.snes.integer_scale} onChange={(e) => setSnes({ integer_scale: e.target.checked })} /> Whole-number scaling (even scanlines, but a border around the picture)
          </label>
          <label className="check" style={{ display: "block" }}>
            <input type="checkbox" checked={emulator.snes.resume} onChange={(e) => setSnes({ resume: e.target.checked })} /> Continue where the game was left
          </label>
          <small className="hint">The game's own saves (battery saves) are always kept.</small>
        </>
      )}
    </div>
  );
}

const PROGRAM_ICON_LABELS: Record<ProgramIcon, string> = {
  gamepad: "Gamepad",
  joystick: "Joystick",
  computer: "Old computer",
  handheld: "Handheld console",
  floppy: "Floppy disk",
  app: "Program",
};

function ProgramsSection(props: { programs: ProgramSettings[]; allIds: string[]; onChange: (programs: ProgramSettings[]) => void }) {
  const { programs, onChange } = props;
  const update = (i: number, patch: Partial<ProgramSettings>) => onChange(programs.map((p, j) => (j === i ? { ...p, ...patch } : p)));
  const add = () => {
    const taken = [...props.allIds, ...programs.map((p) => p.id)];
    let id = "program";
    for (let n = 2; taken.includes(id); n++) id = `program-${n}`;
    onChange([...programs, { id, name: "", command: "", args: [], icon: "gamepad" }]);
  };
  return (
    <section className="card">
      <p className="hint">
        Programs in their own row on the TV, e.g. DOSBox or an emulator (start it in fullscreen with its own option). The remote's return or home button closes
        the program, and it ends when the time is up.
      </p>
      <p className="hint">
        <strong>Only add programs you trust.</strong> They run with the media center's account, which can also change these settings, so nothing that gives
        access to files or other programs (file managers, terminals).
      </p>
      {programs.length === 0 && <p>No programs yet.</p>}
      {programs.map((program, i) => (
        <div className="folder" key={program.id}>
          <div className="row name-row">
            <label className="field">
              <span>Name on the tile</span>
              <input
                type="text"
                maxLength={60}
                value={program.name}
                placeholder="e.g. Space Game"
                onChange={(e) => update(i, { name: e.target.value })}
                onBlur={() => update(i, { name: program.name.trim().replace(/\p{Cc}/gu, "") })}
              />
            </label>
            <button onClick={() => onChange(programs.filter((_, j) => j !== i))} aria-label={`Remove ${program.name || "program"}`}>Remove</button>
          </div>
          <TileImageField
            image={program.image}
            onChange={(image) => {
              const { image: _old, ...rest } = program;
              onChange(programs.map((p, j) => (j === i ? (image ? { ...rest, image } : rest) : p)));
            }}
          />
          <label className="field">
            <span>{program.image ? "Icon (if the picture can't be shown)" : "Icon"}</span>
            <select value={program.icon} onChange={(e) => update(i, { icon: e.target.value as ProgramIcon })}>
              {PROGRAM_ICONS.map((icon) => (
                <option key={icon} value={icon}>{PROGRAM_ICON_LABELS[icon]}</option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>Program or script</span>
            <input
              type="text"
              value={program.command}
              placeholder="dosbox   or   /home/media/games/start.sh"
              onChange={(e) => update(i, { command: e.target.value.trim() })}
            />
            <small className="hint">A program name or the full path of an executable script. Arguments go below.</small>
          </label>
          <label className="field">
            <span>Arguments (one per line, no quotes needed)</span>
            <textarea
              rows={3}
              value={program.args.join("\n")}
              placeholder={"/home/media/dos/game/GAME.EXE\n-fullscreen\n-exit"}
              onChange={(e) => update(i, { args: e.target.value.split("\n") })}
              onBlur={() => update(i, { args: program.args.map((a) => a.trim()).filter((a) => a !== "") })}
            />
          </label>
          <label className="field">
            <span>Start in folder (optional)</span>
            <input
              type="text"
              value={program.working_dir ?? ""}
              placeholder="/home/media/dos/game"
              onChange={(e) => {
                const dir = e.target.value.trim();
                const { working_dir: _old, ...rest } = program;
                onChange(programs.map((p, j) => (j === i ? (dir ? { ...rest, working_dir: dir } : rest) : p)));
              }}
            />
          </label>
        </div>
      ))}
      {programs.length < 50 && <button onClick={add}>Add program</button>}
    </section>
  );
}

function WebsiteEditor(props: {
  site: WebsiteSettings;
  onChange: (patch: Partial<WebsiteSettings>) => void;
  onRemove: () => void;
}) {
  const { site, onChange } = props;
  const domain = site.url === "https://" ? null : websiteDomain(site.url, site.allow_subdomains);

  return (
    <div className="folder">
      <div className="row name-row">
        <label className="field">
          <span>Name on the tile</span>
          <input
            type="text"
            maxLength={60}
            value={site.name}
            placeholder="e.g. KiKA"
            onChange={(e) => onChange({ name: e.target.value })}
            onBlur={() => onChange({ name: site.name.trim().replace(/\p{Cc}/gu, "") })}
          />
        </label>
        <button onClick={props.onRemove} aria-label={`Remove ${site.name || "website"}`}>Remove</button>
      </div>
      <label className="field">
        <span>Start page</span>
        <input
          type="text"
          inputMode="url"
          value={site.url}
          placeholder="https://www.example.com/"
          onChange={(e) => onChange({ url: e.target.value.trim() })}
        />
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={site.allow_subdomains}
          onChange={(e) => onChange({ allow_subdomains: e.target.checked })}
        />{" "}
        Allow all subdomains
      </label>{" "}
      <label className="check" style={{ marginLeft: 18 }}>
        <input type="checkbox" checked={site.show_logo} onChange={(e) => onChange({ show_logo: e.target.checked })} />{" "}
        Show the website's logo on the tile
      </label>
      {site.show_logo && <LogoPreview id={site.id} url={site.url} />}
      {domain !== null && (
        <p className="hint" style={{ margin: "8px 0 0" }}>
          {typeof domain === "string" ? (
            <span style={{ color: "var(--err-text)" }}>{domain}</span>
          ) : domain.subdomains ? (
            <>
              Pages allowed on <strong>{domain.host}</strong> and all its subdomains (e.g. www.{domain.host}).
            </>
          ) : (
            <>
              Pages allowed only on <strong>{domain.host}</strong>.
            </>
          )}
        </p>
      )}
    </div>
  );
}

/**
 * The logo stored for a website. It is looked up when the settings are saved (in the
 * background), so right after saving there may be none yet; "Look again" fetches it now.
 */
function LogoPreview({ id, url }: { id: string; url: string }) {
  const [version, setVersion] = useState(0);
  const [state, setState] = useState<"loading" | "shown" | "none">("loading");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Saving looks for the logo in the background: check again a few times.
  useEffect(() => {
    if (state !== "none") return;
    const timer = setTimeout(() => setVersion((v) => v + 1), 4000);
    return () => clearTimeout(timer);
  }, [state, version]);

  const lookAgain = async () => {
    setBusy(true);
    setError(null);
    try {
      await api("POST", `/api/websites/${id}/logo`);
      setVersion((v) => v + 1);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="logo-preview">
      <div className="logo-plate">
        <img
          key={`${version}-${url}`}
          src={`/api/websites/${id}/logo?v=${version}`}
          alt=""
          style={{ display: state === "shown" ? "block" : "none" }}
          onLoad={() => setState("shown")}
          onError={() => setState("none")}
        />
        {state !== "shown" && <span className="hint">no logo yet</span>}
      </div>
      <div>
        <p className="hint" style={{ margin: 0 }}>
          {state === "shown"
            ? "This logo is shown on the tile."
            : "The logo is looked up on the website after saving. Without one, the tile shows a globe."}
        </p>
        <button className="small" disabled={busy} onClick={lookAgain}>
          {busy ? "Looking…" : "Look again"}
        </button>
        {error && <p className="hint" style={{ color: "var(--err-text)", margin: "4px 0 0" }}>{error}</p>}
      </div>
    </div>
  );
}

function AdminInterfaceTab() {
  const [text, setText] = useState("");
  const [info, setInfo] = useState<{ machineName: string; localOnly: boolean } | null>(null);
  const [notice, setNotice] = useState<Notice>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api<{ allowedHosts: string[]; machineName: string; localOnly: boolean }>("GET", "/api/admin-interface")
      .then((d) => {
        setText(d.allowedHosts.join("\n"));
        setInfo(d);
      })
      .catch((e) => setNotice({ kind: "error", text: (e as Error).message }));
  }, []);

  const checked = checkAllowedHosts(text.split("\n"));
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!checked.ok) return;
    setBusy(true);
    try {
      const saved = await api<{ allowedHosts: string[] }>("PUT", "/api/admin-interface", { allowedHosts: checked.hosts });
      setText(saved.allowedHosts.join("\n"));
      setNotice({ kind: "ok", text: "Saved. The admin panel answers on these names right away." });
    } catch (err) {
      setNotice({ kind: "error", text: (err as Error).message });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="card">
      <form onSubmit={submit}>
        {notice && <div className={`banner ${notice.kind}`}>{notice.text}</div>}
        <label className="field">
          <span>Allowed host names (one per line)</span>
          <textarea rows={5} spellCheck={false} value={text} placeholder={info?.machineName ?? ""} onChange={(e) => setText(e.target.value)} />
        </label>
        {!checked.ok && <div className="banner error">{checked.error}</div>}
        <p className="hint">
          Names you reach the admin panel by, e.g. one your router gives this computer. Always reachable, without being listed: localhost, 127.0.0.1, this computer's IP addresses
          {info && <>, {info.machineName} and {info.machineName}.local</>}.
        </p>
        {info?.localOnly && <div className="banner error">The admin panel only listens on this computer (<code>--host</code> setting), so other names won't reach it.</div>}
        <button className="primary" disabled={busy || !checked.ok || info === null}>Save</button>
      </form>
    </section>
  );
}

function ChangePassword() {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [notice, setNotice] = useState<Notice>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api("POST", "/api/password", { current, next });
      setNotice({ kind: "ok", text: "Password changed." });
      setCurrent("");
      setNext("");
    } catch (err) {
      setNotice({ kind: "error", text: (err as Error).message });
    }
  };

  return (
    <section className="card">
      <form onSubmit={submit}>
        {notice && <div className={`banner ${notice.kind}`}>{notice.text}</div>}
        <label className="field">
          <span>Current password</span>
          <input type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
        </label>
        <label className="field">
          <span>New password (at least 8 characters)</span>
          <input type="password" autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} />
        </label>
        <button className="primary" disabled={!current || !next}>Change password</button>
      </form>
    </section>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
