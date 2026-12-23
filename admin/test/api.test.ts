import { afterAll, beforeAll, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, rmSync, statSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, type Server as NetServer } from "node:net";
import { join } from "node:path";
import { createAdminServer, searchStatus } from "../src/app";

// Short paths: Unix socket paths are limited to 107 characters.
const configDir = mkdtempSync("/tmp/fn-admin-cfg-");
const runtimeDir = mkdtempSync("/tmp/fn-admin-run-");
const received: string[] = [];
const requests: Record<string, unknown>[] = [];
let fakeMediaCenter: NetServer;
let server: ReturnType<typeof createAdminServer>;
let base: string;
let runningPids: number[] = [4242];

beforeAll(async () => {
  // Fake media center control socket: records commands, answers ok.
  fakeMediaCenter = createServer((socket) => {
    socket.on("data", (data) => {
      for (const line of data.toString().split("\n").filter(Boolean)) {
        const request = JSON.parse(line);
        const { command } = request;
        received.push(command);
        requests.push(request);
        const search = { enabled: true, building: false, folders: 3, indexed_folders: 2, entries: 12345, built_at: 1_800_000_000 };
        const status = { ok: true, search, pid: 4242, config_version: 1, config_error: null, locked: false, lock_reason: null, remaining_secs: 600, used_today_secs: 1200, used_week_secs: 5400, unlocked_until: null };
        socket.write(`${JSON.stringify(command === "status" ? status : { ok: true })}\n`);
      }
    });
  });
  await new Promise<void>((resolve) => fakeMediaCenter.listen(join(runtimeDir, "curator.sock"), resolve));
  // Own logo/aerial folders: the tests must never touch the real cache.
  server = createAdminServer({
    configDir,
    runtimeDir,
    port: 0,
    hostname: "127.0.0.1",
    logoDir: join(configDir, "logos"),
    aerialDir: join(configDir, "aerial"),
    statisticsDir: join(configDir, "statistics"),
    remotePowerRule: join(configDir, "remote-power.rules"),
    libraryDir: join(configDir, "library"),
    wallpaperDir: join(configDir, "wallpapers"),
    tileImageDir: join(configDir, "images"),
    listMediaCenters: async () => runningPids,
  });
  base = `http://127.0.0.1:${server.port}`;
});

afterAll(() => {
  server.stop(true);
  fakeMediaCenter.close();
  rmSync(configDir, { recursive: true, force: true });
  rmSync(runtimeDir, { recursive: true, force: true });
});

let cookie = "";
const mutating = { "Content-Type": "application/json", "X-Curator": "1" };

async function call(method: string, path: string, body?: unknown, headers: Record<string, string> = mutating) {
  const res = await fetch(base + path, {
    method,
    headers: { ...headers, ...(cookie ? { Cookie: cookie } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const setCookie = res.headers.get("set-cookie");
  if (setCookie) cookie = setCookie.split(";")[0]!;
  return { status: res.status, data: (await res.json()) as Record<string, any> };
}

test("serves the admin page", async () => {
  const res = await fetch(`${base}/`);
  expect(res.status).toBe(200);
  expect(await res.text()).toContain('<div id="root">');
});

test("first start: not set up, nothing accessible", async () => {
  expect((await call("GET", "/api/state")).data).toEqual({ setUp: false, loggedIn: false, setupAllowed: true });
  expect((await call("GET", "/api/config")).status).toBe(401);
});

test("the first password can't be set from another device", async () => {
  const dir = mkdtempSync("/tmp/fn-admin-remote-");
  const remote = createAdminServer({ configDir: dir, runtimeDir, port: 0, hostname: "127.0.0.1", clientAddress: "192.168.1.30", aerialDir: join(dir, "aerial") });
  const url = `http://127.0.0.1:${remote.port}`;
  try {
    const state = await (await fetch(`${url}/api/state`)).json();
    expect(state).toEqual({ setUp: false, loggedIn: false, setupAllowed: false });
    const res = await fetch(`${url}/api/setup`, { method: "POST", headers: mutating, body: JSON.stringify({ password: "correct horse" }) });
    expect(res.status).toBe(403);
    expect(existsSync(join(dir, "admin.json"))).toBe(false);
  } finally {
    remote.stop(true);
    rmSync(dir, { recursive: true, force: true });
  }
});

test("setup needs the CSRF header and a long enough password", async () => {
  expect((await call("POST", "/api/setup", { password: "longenough" }, { "Content-Type": "application/json" })).status).toBe(403);
  expect((await call("POST", "/api/setup", { password: "short" })).status).toBe(400);
});

test("setup sets the password once, stored only as argon2 hash", async () => {
  const r = await call("POST", "/api/setup", { password: "correct horse" });
  expect(r.status).toBe(200);
  expect(cookie).toStartWith("curator_session=");
  const adminFile = join(configDir, "admin.json");
  const stored = readFileSync(adminFile, "utf8");
  expect(stored).toContain("$argon2id$");
  expect(stored).not.toContain("correct horse");
  expect(statSync(adminFile).mode & 0o777).toBe(0o600);

  const again = await call("POST", "/api/setup", { password: "another one" });
  expect(again.status).toBe(400);
});

test("folder picker needs a login", async () => {
  const saved = cookie;
  cookie = "";
  expect((await call("GET", "/api/browse?path=/")).status).toBe(401);
  cookie = saved;
});

test("rejects foreign Host headers (DNS rebinding), accepts IP addresses", async () => {
  expect((await call("GET", "/api/state", undefined, { Host: "evil.example:80" })).status).toBe(403);
  expect((await call("GET", "/api/state", undefined, { Host: `evil.example:${server.port}` })).status).toBe(403);
  expect((await call("GET", "/api/state", undefined, { Host: "192.168.1.20:1" })).status).toBe(403);
  expect((await call("GET", "/api/state", undefined, { Host: `192.168.1.20:${server.port}` })).status).toBe(200);
});

test("rejects requests from another origin (CSRF)", async () => {
  const r = await call("PUT", "/api/config", { version: 1 }, { ...mutating, Origin: "http://evil.example" });
  expect(r.status).toBe(403);
});

test("reads default config, rejects invalid, saves and applies valid config", async () => {
  const get = await call("GET", "/api/config");
  expect(get.status).toBe(200);
  expect(get.data.config.home_screens[0].discs.enabled).toBe(true);

  const bad = await call("PUT", "/api/config", { version: 1, discs: { audio_languages: ["german"] } });
  expect(bad.status).toBe(400);
  expect(bad.data.error).toContain("language code");

  received.length = 0;
  const good = await call("PUT", "/api/config", { version: 1, discs: { allow_disc_menu: false, audio_languages: ["deu"] } });
  expect(good.data).toEqual({ saved: true, applied: { ok: true } });
  expect(received).toEqual(["reload"]);
  const written = JSON.parse(readFileSync(join(configDir, "config.json"), "utf8"));
  // Version 1 input is written as version 2: one home screen.
  expect(written).toEqual({
    version: 2,
    home_screens: [
      {
        id: "home",
        name: "Home",
        default: true,
        home: { title: "curator", show_title: true, language: "auto", theme: "dark", wallpaper: null, wallpaper_blur: 0, search: false },
        discs: { enabled: true, allow_disc_menu: false, audio_languages: ["deu"], subtitle_languages: [] },
        folders: [],
        emulators: [],
        programs: [],
        websites: [],
        games: { pong: { enabled: false, computer_level: "normal", points_to_win: 7 }, bricks: { enabled: false, lives: 5, sound: false }, blocks: { enabled: false, start_level: 0, sound: false }, dodger: { enabled: false, sound: false, music: false } },
        slideshow: { interval_secs: 0, endless: false, shuffle: false, transition: "none", ken_burns: false },
        tv: [],
        radio: [],
        limits: [],
      },
    ],
    parental: { pin_backoff_doubling: true },
    screensaver: { mode: "title", idle_minutes: 10, aerial_quality: "1080p_h264", aerial_videos: [] },
    statistics: { enabled: false, keep_days: 90 },
    power: { enabled: true },
  });
});

test("game files are uploaded into our own folder only", async () => {
  const upload = (query: string, body: BodyInit, headers: Record<string, string> = { "X-Curator": "1", Cookie: cookie }) =>
    fetch(`${base}/api/emulators/upload?${query}`, { method: "POST", headers, body });
  const library = join(configDir, "library");
  // Whatever the name says, it lands in the library.
  const good = await upload("kind=snes&name=" + encodeURIComponent("../../evil game.SFC"), "rom-data");
  expect(good.status).toBe(200);
  const { path } = (await good.json()) as { path: string };
  expect(path).toBe(join(library, "snes", "evil game.sfc"));
  expect(readFileSync(path, "utf8")).toBe("rom-data");
  // Never over an existing file.
  const again = (await (await upload("kind=snes&name=evil%20game.sfc", "other")).json()) as { path: string };
  expect(again.path).toBe(join(library, "snes", "evil game-2.sfc"));
  expect(readFileSync(path, "utf8")).toBe("rom-data");
  expect((await upload("kind=dos&name=game.zip", "zip-data")).status).toBe(200);
  for (const query of ["kind=snes&name=a.exe", "kind=dos&name=a.cue", "kind=dos&name=a.sfc", "kind=c64&name=a.img", "kind=snes&name=.sfc", "kind=snes"]) {
    expect((await upload(query, "x")).status).toBe(400);
  }
  expect((await upload("kind=snes&name=a.sfc", "x", { Cookie: cookie })).status).toBe(403);
  expect((await upload("kind=snes&name=a.sfc", "x", { "X-Curator": "1" })).status).toBe(401);
});

test("uploads no game uses go away, later and only those", async () => {
  const { pruneLibrary } = await import("../src/emulator-library");
  const { defaultConfig, newEmulator } = await import("../src/config");
  const library = join(configDir, "prune");
  mkdirSync(join(library, "snes"), { recursive: true });
  const used = join(library, "snes", "used.sfc");
  const unused = join(library, "snes", "unused.sfc");
  writeFileSync(used, "x");
  writeFileSync(unused, "x");
  const config = defaultConfig();
  const game = newEmulator("g");
  game.system = "snes";
  game.snes.rom = used;
  config.home_screens[0]!.emulators.push(game);
  expect(await pruneLibrary(library, config)).toBe(0);
  expect(await pruneLibrary(library, config, Date.now() + 2 * 86400_000)).toBe(1);
  expect(existsSync(used)).toBe(true);
  expect(existsSync(unused)).toBe(false);
});

test("wallpapers: uploaded by their magic bytes, served, path names refused", async () => {
  const upload = (body: BodyInit | Uint8Array, headers: Record<string, string> = { "X-Curator": "1", Cookie: cookie, "Content-Type": "image/gif" }) =>
    fetch(`${base}/api/wallpaper`, { method: "POST", headers, body: body as BodyInit });
  const dir = join(configDir, "wallpapers");
  const bytes = (...parts: (number[] | string)[]) =>
    new Uint8Array(parts.flatMap((p) => (typeof p === "string" ? [...p].map((c) => c.charCodeAt(0)) : p)));
  const samples: [string, Uint8Array, string][] = [
    ["jpg", bytes([0xff, 0xd8, 0xff, 0xe0], "rest"), "image/jpeg"],
    ["png", bytes([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], "rest"), "image/png"],
    ["webp", bytes("RIFF", [1, 2, 3, 4], "WEBPVP8 "), "image/webp"],
    ["avif", bytes([0, 0, 0, 16], "ftypavif", [0, 0, 0, 0]), "image/avif"],
    // "avis" only among the compatible brands.
    ["avif", bytes([0, 0, 0, 24], "ftypmif1", [0, 0, 0, 0], "miafavis"), "image/avif"],
  ];
  for (const [type, body, contentType] of samples) {
    const res = await upload(body);
    expect(res.status).toBe(200);
    const { file } = (await res.json()) as { file: string };
    expect(file).toMatch(new RegExp(`^[0-9a-f]{32}\\.${type}$`));
    expect(new Uint8Array(readFileSync(join(dir, file)))).toEqual(body as Uint8Array<ArrayBuffer>);
    const served = await fetch(`${base}/api/wallpaper/${file}`, { headers: { Cookie: cookie } });
    expect(served.status).toBe(200);
    expect(served.headers.get("content-type")).toBe(contentType);
    expect(new Uint8Array(await served.arrayBuffer())).toEqual(body as Uint8Array<ArrayBuffer>);
    expect((await fetch(`${base}/api/wallpaper/${file}`)).status).toBe(401);
  }
  // Each upload gets its own name.
  const a = (await (await upload(samples[0]![1])).json()) as { file: string };
  const b = (await (await upload(samples[0]![1])).json()) as { file: string };
  expect(a.file).not.toBe(b.file);
  // Wrong magic bytes, whatever the browser claims.
  for (const body of ["GIF89a....", bytes([0, 0, 0, 16], "ftypmp42", [0, 0, 0, 0]), bytes([0, 0, 0, 8], "ftypavif"), "RIFF1234WAVE", "", bytes([0xff, 0xd8])]) {
    expect((await upload(body, { "X-Curator": "1", Cookie: cookie, "Content-Type": "image/jpeg" })).status).toBe(400);
  }
  const big = new Uint8Array(10 * 1024 * 1024 + 1);
  big.set([0xff, 0xd8, 0xff]);
  expect((await upload(big)).status).toBe(413);
  expect((await upload(big.subarray(0, 10 * 1024 * 1024))).status).toBe(200);
  expect((await upload(samples[0]![1], { Cookie: cookie })).status).toBe(403);
  expect((await upload(samples[0]![1], { "X-Curator": "1", Cookie: cookie, Origin: "http://evil.example" })).status).toBe(403);
  expect((await upload(samples[0]![1], { "X-Curator": "1" })).status).toBe(401);
  // Only our own names are served.
  writeFileSync(join(configDir, "secret.jpg"), "x");
  for (const name of ["..%2Fsecret.jpg", "%2E%2E%2Fsecret.jpg", "abc.jpg", `${"a".repeat(32)}.gif`, `${"a".repeat(32)}.jpg`]) {
    expect((await fetch(`${base}/api/wallpaper/${name}`, { headers: { Cookie: cookie } })).status).toBe(404);
  }
  // The other routes keep their small body limit.
  expect((await call("PUT", "/api/config", { version: 2, padding: "x".repeat(70 * 1024) })).status).toBe(400);
});

test("tile pictures: JPEG, PNG or WebP, served, no AVIF, no path names", async () => {
  const upload = (body: Uint8Array, headers: Record<string, string> = { "X-Curator": "1", Cookie: cookie }) =>
    fetch(`${base}/api/tile-image`, { method: "POST", headers, body: body as BodyInit });
  const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2]);
  const res = await upload(png);
  expect(res.status).toBe(200);
  const { file } = (await res.json()) as { file: string };
  expect(file).toMatch(/^[0-9a-f]{32}\.png$/);
  expect(new Uint8Array(readFileSync(join(configDir, "images", file)))).toEqual(png as Uint8Array<ArrayBuffer>);
  const served = await fetch(`${base}/api/tile-image/${file}`, { headers: { Cookie: cookie } });
  expect(served.status).toBe(200);
  expect(served.headers.get("content-type")).toBe("image/png");
  expect((await fetch(`${base}/api/tile-image/${file}`)).status).toBe(401);
  const avif = new Uint8Array([0, 0, 0, 16, ..."ftypavif".split("").map((c) => c.charCodeAt(0)), 0, 0, 0, 0]);
  expect((await upload(avif)).status).toBe(400);
  expect((await upload(png, { Cookie: cookie })).status).toBe(403);
  expect((await upload(png, { "X-Curator": "1" })).status).toBe(401);
  for (const name of ["..%2Fsecret.jpg", `${"a".repeat(32)}.avif`, `${"a".repeat(32)}.jpg`]) {
    expect((await fetch(`${base}/api/tile-image/${name}`, { headers: { Cookie: cookie } })).status).toBe(404);
  }
});

test("tile pictures no program or emulator uses go away, later and only ours", async () => {
  const { pruneTileImages } = await import("../src/wallpapers");
  const { defaultConfig, newEmulator } = await import("../src/config");
  const { utimesSync } = await import("node:fs");
  const dir = join(configDir, "prune-images");
  mkdirSync(dir, { recursive: true });
  const [program, emulator, unused, other] = [`${"1".repeat(32)}.png`, `${"2".repeat(32)}.jpg`, `${"3".repeat(32)}.webp`, "notes.txt"];
  for (const name of [program, emulator, unused, other]) writeFileSync(join(dir, name), "x");
  const config = defaultConfig();
  config.home_screens[0]!.programs.push({ id: "p", name: "P", command: "x", args: [], icon: "app", image: program });
  config.home_screens[0]!.emulators.push({ ...newEmulator("e"), image: emulator });
  expect(await pruneTileImages(dir, config)).toBe(0); // fresh: may still be saved
  const old = new Date(Date.now() - 2 * 86400_000);
  for (const name of [program, emulator, unused, other]) utimesSync(join(dir, name), old, old);
  expect(await pruneTileImages(dir, config)).toBe(1);
  expect([program, emulator, other].every((n) => existsSync(join(dir, n)))).toBe(true);
  expect(existsSync(join(dir, unused))).toBe(false);
});

test("wallpapers no home screen uses go away, later and only ours", async () => {
  const { pruneWallpapers } = await import("../src/wallpapers");
  const { defaultConfig } = await import("../src/config");
  const { utimesSync } = await import("node:fs");
  const dir = join(configDir, "prune-wallpapers");
  mkdirSync(dir, { recursive: true });
  const used = `${"1".repeat(32)}.png`;
  const unused = `${"2".repeat(32)}.jpg`;
  const fresh = `${"3".repeat(32)}.webp`;
  const other = "holiday.jpg";
  const old = (Date.now() - 2 * 86400_000) / 1000;
  for (const name of [used, unused, fresh, other]) writeFileSync(join(dir, name), "x");
  for (const name of [used, unused, other]) utimesSync(join(dir, name), old, old);
  const config = defaultConfig();
  config.home_screens[0]!.home.wallpaper = used;
  expect(await pruneWallpapers(dir, config)).toBe(1);
  expect([used, unused, fresh, other].map((n) => existsSync(join(dir, n)))).toEqual([true, false, true, true]);
  // A missing folder is fine.
  expect(await pruneWallpapers(join(dir, "missing"), config)).toBe(0);
});

test("saving the config removes old unused wallpapers", async () => {
  const { utimesSync } = await import("node:fs");
  const dir = join(configDir, "wallpapers");
  mkdirSync(dir, { recursive: true });
  const kept = `${"4".repeat(32)}.jpg`;
  const gone = `${"5".repeat(32)}.jpg`;
  const old = (Date.now() - 2 * 86400_000) / 1000;
  for (const name of [kept, gone]) {
    writeFileSync(join(dir, name), "x");
    utimesSync(join(dir, name), old, old);
  }
  const { data } = await call("GET", "/api/config");
  const config = data.config;
  config.home_screens[0].home = { ...config.home_screens[0].home, theme: "light", wallpaper: kept, wallpaper_blur: 40 };
  expect((await call("PUT", "/api/config", config)).status).toBe(200);
  expect((await call("GET", "/api/config")).data.config.home_screens[0].home).toMatchObject({ theme: "light", wallpaper: kept, wallpaper_blur: 40 });
  for (let i = 0; i < 50 && existsSync(join(dir, gone)); i++) await Bun.sleep(10);
  expect(existsSync(join(dir, kept))).toBe(true);
  expect(existsSync(join(dir, gone))).toBe(false);
});

test("allowed host names apply at once and are saved", async () => {
  const asHost = (host: string) => fetch(`${base}/api/state`, { headers: { Host: `${host}:${server.port}` } });
  expect((await asHost("tv.fritz.box")).status).toBe(403);
  const saved = await call("PUT", "/api/admin-interface", { allowedHosts: ["TV.Fritz.Box", " ", "tv.fritz.box"] });
  expect(saved.data).toEqual({ saved: true, allowedHosts: ["tv.fritz.box"] });
  expect((await asHost("tv.fritz.box")).status).toBe(200);
  expect(JSON.parse(readFileSync(join(configDir, "admin-server.json"), "utf8"))).toEqual({ allowed_hosts: ["tv.fritz.box"] });
  expect((await call("GET", "/api/admin-interface")).data.allowedHosts).toEqual(["tv.fritz.box"]);
  // localhost and the IP address don't depend on the list.
  await call("PUT", "/api/admin-interface", { allowedHosts: [] });
  expect((await asHost("tv.fritz.box")).status).toBe(403);
  expect((await asHost("localhost")).status).toBe(200);
  expect((await asHost("127.0.0.1")).status).toBe(200);
  for (const bad of [["http://tv"], ["tv:8787"], ["a b"], ["tv/x"], "tv", [1], Array.from({ length: 33 }, (_, i) => `h${i}`)]) {
    expect((await call("PUT", "/api/admin-interface", { allowedHosts: bad })).status).toBe(400);
  }
});

test("restart is passed to the media center", async () => {
  received.length = 0;
  const r = await call("POST", "/api/restart");
  expect(r.data).toEqual({ ok: true });
  expect(received).toEqual(["restart"]);
});

test("channel logos: only the list's own, only after login", async () => {
  const logo = await fetch(`${base}/api/broadcast/tv/zdf`, { headers: { Cookie: cookie } });
  expect(logo.status).toBe(200);
  expect(logo.headers.get("Content-Type")).toBe("image/png");
  const bytes = new Uint8Array(await logo.arrayBuffer());
  expect([...bytes.slice(0, 4)]).toEqual([0x89, 0x50, 0x4e, 0x47]);
  expect((await fetch(`${base}/api/broadcast/radio/maus`, { headers: { Cookie: cookie } })).status).toBe(200);
  expect((await fetch(`${base}/api/broadcast/tv/zdf`)).status).toBe(401);
  for (const bad of ["tv/unknown", "radio/zdf", "music/zdf", "tv/..%2Fradio%2Fmaus", "tv/%2E%2E"]) {
    expect((await fetch(`${base}/api/broadcast/${bad}`, { headers: { Cookie: cookie } })).status).not.toBe(200);
  }
});

test("search reindex is passed to the media center, with the security checks", async () => {
  requests.length = 0;
  expect((await call("POST", "/api/search/reindex")).data).toEqual({ ok: true });
  expect(requests).toEqual([{ command: "reindex" }]);
  requests.length = 0;
  // No X-Curator header, a foreign Origin, no session: refused, nothing sent.
  expect((await call("POST", "/api/search/reindex", undefined, { "Content-Type": "application/json" })).status).toBe(403);
  expect((await call("POST", "/api/search/reindex", undefined, { ...mutating, Origin: "http://evil.example" })).status).toBe(403);
  expect((await call("GET", "/api/search/reindex")).status).not.toBe(200);
  const saved = cookie;
  cookie = "";
  expect((await call("POST", "/api/search/reindex")).status).toBe(401);
  cookie = saved;
  expect(requests).toEqual([]);
});

test("status passes the search index through", async () => {
  const r = await call("GET", "/api/status");
  expect(r.data.search).toEqual({ enabled: true, building: false, folders: 3, indexedFolders: 2, entries: 12345, builtAt: 1_800_000_000 });
  // Older media centers don't send it; malformed values are dropped.
  expect(searchStatus(undefined)).toBeNull();
  expect(searchStatus({ enabled: true, building: false, folders: 1, indexed_folders: 0, entries: 0, built_at: null })).toEqual({
    enabled: true, building: false, folders: 1, indexedFolders: 0, entries: 0, builtAt: null,
  });
  for (const bad of [null, [], { enabled: "yes", building: false, folders: 1, indexed_folders: 0, entries: 0, built_at: null },
    { enabled: true, building: false, folders: -1, indexed_folders: 0, entries: 0, built_at: null },
    { enabled: true, building: false, folders: 1, indexed_folders: 0, entries: 0, built_at: "today" }]) {
    expect(searchStatus(bad)).toBeNull();
  }
});

test("usage statistics are read and can be deleted", async () => {
  const dir = join(configDir, "statistics");
  mkdirSync(dir, { recursive: true });
  const now = Math.floor(Date.now() / 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  const d = new Date();
  const today = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  writeFileSync(
    join(dir, `${today}.jsonl`),
    `${JSON.stringify({ from: now - 600, until: now - 300, home_screen: "kids", category: "music", item: "Stories", detail: "a.mp3" })}\nnot json\n`,
  );
  writeFileSync(join(dir, "notes.txt"), "keep me");
  const r = await call("GET", "/api/statistics?days=7");
  expect(r.data.entries).toEqual([
    { from: now - 600, until: now - 300, home_screen: "kids", category: "music", item: "Stories", detail: "a.mp3" },
  ]);
  for (const bad of ["0", "367", "x"]) expect((await call("GET", `/api/statistics?days=${bad}`)).status).toBe(400);
  expect((await call("DELETE", "/api/statistics")).data).toEqual({ ok: true, deleted: 1 });
  expect((await call("GET", "/api/statistics?days=7")).data.entries).toEqual([]);
  expect(readFileSync(join(dir, "notes.txt"), "utf8")).toBe("keep me");
});

test("folder picker lists only visible directories, read-only", async () => {
  const base = mkdtempSync("/tmp/fn-admin-browse-");
  for (const d of ["Movies", "Music 10", "Music 2", ".hidden"]) mkdirSync(join(base, d));
  writeFileSync(join(base, "file.mkv"), "x");
  const r = await call("GET", `/api/browse?path=${encodeURIComponent(base)}`);
  expect(r.data.dirs).toEqual(["Movies", "Music 2", "Music 10"]);
  expect(r.data.parent).toBe("/tmp");
  expect((await call("GET", "/api/browse?path=relative")).status).toBe(400);
  expect((await call("GET", `/api/browse?path=${encodeURIComponent(base + "/../etc")}`)).status).toBe(400);
  const missing = await call("GET", `/api/browse?path=${encodeURIComponent(base + "/nope")}`);
  expect(missing.data.error).toBe("This folder doesn't exist.");
  rmSync(base, { recursive: true, force: true });
});

test("saves folders", async () => {
  const folders = [{ id: "movies", name: "Movies", path: "/srv/movies", video: true, audio: false, images: true, remember_recent: true }];
  const r = await call("PUT", "/api/config", { version: 1, folders });
  expect(r.data.saved).toBe(true);
  expect(JSON.parse(readFileSync(join(configDir, "config.json"), "utf8")).home_screens[0].folders).toEqual(folders);
});

test("status comes from the media center", async () => {
  expect((await call("GET", "/api/status")).data).toEqual({
    running: true,
    remotePowerFree: false,
    homeScreen: null,
    activeHomeScreen: null,
    activeLocked: false,
    extraInstances: 0,
    extraPids: [],
    configError: null,
    locked: false,
    lockReason: null,
    remainingSecs: 600,
    usedTodaySecs: 1200,
    usedWeekSecs: 5400,
    unlockedUntil: null,
    remote: null,
    search: { enabled: true, building: false, folders: 3, indexedFolders: 2, entries: 12345, builtAt: 1_800_000_000 },
  });
});

test("warns about media centers that don't get the changes", async () => {
  runningPids = [4242, 5555];
  const { data } = await call("GET", "/api/status");
  expect(data.extraInstances).toBe(1);
  expect(data.extraPids).toEqual([5555]);
  runningPids = [4242];
  expect((await call("GET", "/api/status")).data.extraInstances).toBe(0);
});

test("PIN: 4-8 digits, stored only as hash, never sent to the browser, kept on save", async () => {
  for (const bad of ["123", "123456789", "12a4", 1234]) {
    expect((await call("POST", "/api/pin", { pin: bad })).status).toBe(400);
  }
  expect((await call("POST", "/api/pin", { pin: "2468" })).data.saved).toBe(true);
  const file = readFileSync(join(configDir, "config.json"), "utf8");
  expect(file).toContain("$argon2id$");
  expect(file).not.toContain("2468");
  expect(JSON.parse(file).parental.pin_length).toBe(4);

  const got = await call("GET", "/api/config");
  expect(got.data.pinSet).toBe(true);
  expect(got.data.pinAutoSubmit).toBe(true);
  expect(JSON.stringify(got.data)).not.toContain("argon2");

  // A normal save keeps the PIN; the browser can't set the hash directly.
  const limits = [{ type: "budget", minutes: 60, scope: { kind: "every_day" } }];
  const screens = got.data.config.home_screens.map((s: object) => ({ ...s, limits }));
  await call("PUT", "/api/config", { ...got.data.config, home_screens: screens, parental: { pin_backoff_doubling: false } });
  const after = JSON.parse(readFileSync(join(configDir, "config.json"), "utf8"));
  expect(after.parental.pin_hash).toStartWith("$argon2id$");
  expect(after.parental.pin_length).toBe(4);
  expect(after.home_screens[0].limits).toEqual(limits);
  expect(after.parental.pin_backoff_doubling).toBe(false);
  const sneaky = await call("PUT", "/api/config", { version: 1, parental: { pin_hash: "$argon2id$x" } });
  expect(sneaky.status).toBe(400);

  await call("DELETE", "/api/pin");
  expect((await call("GET", "/api/config")).data.pinSet).toBe(false);
  const removed = JSON.parse(readFileSync(join(configDir, "config.json"), "utf8")).parental;
  expect(removed.pin_hash).toBeUndefined();
  expect(removed.pin_length).toBeUndefined();
});

test("unlock and lock are forwarded to the media center", async () => {
  requests.length = 0;
  expect((await call("POST", "/api/unlock", { minutes: 30 })).data).toEqual({ ok: true });
  expect((await call("POST", "/api/unlock", { rest_of_day: true })).data).toEqual({ ok: true });
  expect((await call("POST", "/api/unlock/end")).data).toEqual({ ok: true });
  expect((await call("POST", "/api/lock")).data).toEqual({ ok: true });
  expect(requests).toEqual([
    { command: "unlock", minutes: 30 },
    { command: "unlock", rest_of_day: true },
    { command: "end_unlock" },
    { command: "lock" },
  ]);
  // For a certain home screen; switching the TV.
  requests.length = 0;
  await call("POST", "/api/lock", { home_screen: "kids" });
  await call("POST", "/api/unlock", { minutes: 30, home_screen: "kids" });
  await call("POST", "/api/unlock/end", { home_screen: "kids" });
  await call("POST", "/api/home-screen", { home_screen: "kids" });
  await call("GET", "/api/status?home_screen=kids");
  expect(requests).toEqual([
    { command: "lock", home_screen: "kids" },
    { command: "unlock", minutes: 30, home_screen: "kids" },
    { command: "end_unlock", home_screen: "kids" },
    { command: "switch_home_screen", home_screen: "kids" },
    { command: "status", home_screen: "kids" },
  ]);
  for (const bad of ["../x", "A", 5]) {
    expect((await call("POST", "/api/lock", { home_screen: bad })).status).toBe(400);
    expect((await call("POST", "/api/home-screen", { home_screen: bad })).status).toBe(400);
  }
  expect((await call("POST", "/api/home-screen", {})).status).toBe(400);
  expect((await call("GET", "/api/status?home_screen=..%2Fx")).status).toBe(400);
  requests.length = 0;
  expect((await call("POST", "/api/remote/calibrate")).data).toEqual({ ok: true });
  expect(requests).toEqual([{ command: "calibrate_remote" }]);
  requests.length = 0;
  expect((await call("POST", "/api/gamepad/calibrate")).data).toEqual({ ok: true });
  expect(requests).toEqual([{ command: "calibrate_gamepad" }]);
  for (const bad of [{}, { minutes: 0 }, { minutes: 2000 }, { minutes: "30" }]) {
    expect((await call("POST", "/api/unlock", bad)).status).toBe(400);
  }
});

test("logout ends the session", async () => {
  await call("POST", "/api/logout");
  expect((await call("GET", "/api/config")).status).toBe(401);
});

test("wrong passwords lock the login for a while", async () => {
  for (let i = 0; i < 5; i++) {
    expect((await call("POST", "/api/login", { password: "wrong password" })).data.error).toBe("Wrong password.");
  }
  const locked = await call("POST", "/api/login", { password: "correct horse" });
  expect(locked.status).toBe(401);
  expect(locked.data.error).toContain("Too many wrong passwords");
});
