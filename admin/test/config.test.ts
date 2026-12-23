import { expect, test } from "bun:test";
import example from "../../docs/config.example.json";
import { addHomeScreen, cleanScreenName, defaultConfig, defaultScreen, makeDefaultScreen, removeHomeScreen, isNormalizedAbsolutePath, validateConfig, websiteDomain } from "../src/config";

test("the example config is valid", () => {
  const v = validateConfig(example);
  expect(v.ok).toBe(true);
  if (v.ok) expect(v.config.home_screens[0]!.discs.audio_languages).toEqual(["deu", "eng"]);
});

test("TV channels and radio stations", () => {
  const v = validateConfig(example);
  if (!v.ok) throw new Error(v.error);
  expect(v.config.home_screens[0]?.tv).toEqual(["kika", "das-erste", "zdf"]);
  expect(v.config.home_screens[0]?.radio).toEqual(["maus", "wdr-5"]);
  // Unknown ids are fine (the media center skips them); missing = none.
  const c = validateConfig({ version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: ["gone"] }] });
  if (!c.ok) throw new Error(c.error);
  expect(c.config.home_screens[0]?.tv).toEqual(["gone"]);
  expect(c.config.home_screens[0]?.radio).toEqual([]);
});

test("the example folders are valid", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.home_screens[0]!.folders.map((f) => f.id)).toEqual(["movies", "photos", "stories"]);
});

test("the screensaver settings", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.screensaver).toEqual({
    mode: "aerial",
    idle_minutes: 10,
    aerial_quality: "1080p_hevc",
    aerial_videos: ["B876B645-3955-420E-99DF-60139E451CF3", "6C3D54AE-0871-498A-81D0-56ED24E5FE9F"],
  });
  const d = validateConfig({ version: 1 });
  expect(d.ok && d.config.screensaver).toEqual({ mode: "title", idle_minutes: 10, aerial_quality: "1080p_h264", aerial_videos: [] });
});

test("the games settings, also from their old place", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.home_screens[0]!.games).toEqual({ pong: { enabled: true, computer_level: "easy", points_to_win: 5 }, bricks: { enabled: true, lives: 3, sound: true }, blocks: { enabled: true, start_level: 2, sound: false }, dodger: { enabled: true, sound: true, music: true } });
  const d = validateConfig({ version: 1 });
  expect(d.ok && d.config.home_screens[0]!.games).toEqual({ pong: { enabled: false, computer_level: "normal", points_to_win: 7 }, bricks: { enabled: false, lives: 5, sound: false }, blocks: { enabled: false, start_level: 0, sound: false }, dodger: { enabled: false, sound: false, music: false } });
  const old = validateConfig({ version: 1, programs: { pong: { enabled: true, points_to_win: 9 } } });
  expect(old.ok && old.config.home_screens[0]!.games.pong).toEqual({ enabled: true, computer_level: "normal", points_to_win: 9 });
  expect(old.ok && "programs" in old.config).toBe(false);
  const both = validateConfig({ version: 1, programs: { pong: { enabled: true } }, games: { pong: { enabled: false } } });
  expect(both.ok && both.config.home_screens[0]!.games.pong.enabled).toBe(false);
});

test("home screens", () => {
  const v = validateConfig(example);
  if (!v.ok) throw new Error(v.error);
  expect(v.config.home_screens.map((s) => [s.id, s.default])).toEqual([["family", true], ["kids", false]]);
  expect(defaultScreen(v.config).id).toBe("family");
  expect(v.config.home_screens[1]!.limits.length).toBe(1);
  expect(v.config.statistics).toEqual({ enabled: true, keep_days: 90 });
  expect(v.config.power).toEqual({ enabled: true });
  const games = v.config.home_screens[1]!.emulators;
  expect(games[0]!.dos.drives).toEqual([{ letter: "C", path: "/home/media/dos/space" }, { letter: "A", path: "/home/media/dos/disk1.img" }]);
  expect(games[1]!.snes).toEqual({ rom: "/home/media/snes/racer.sfc", filter: "crt_geom", aspect: "4_3", integer_scale: false, resume: true });
  expect(games[0]!.dos.keep_saves).toBe(true);
  expect(v.config.home_screens[1]!.programs).toEqual([
    { id: "kids-dos-game", name: "DOS Game", command: "dosbox", args: ["/home/media/dos/game/GAME.EXE", "-fullscreen", "-exit"], working_dir: "/home/media/dos/game", icon: "computer" },
  ]);
  // Written form is accepted again unchanged.
  const again = validateConfig(JSON.parse(JSON.stringify(v.config)));
  expect(again.ok && again.config).toEqual(v.config);
});

test("adding, starring and removing home screens", () => {
  const v = validateConfig(example);
  if (!v.ok) throw new Error(v.error);
  const added = addHomeScreen(v.config, "Kids");
  expect(added.id).toBe("kids-2"); // "kids" is taken
  const copy = added.config.home_screens.at(-1)!;
  const family = v.config.home_screens[0]!;
  expect(copy.default).toBe(false);
  expect(copy.name).toBe("Kids");
  expect(copy.folders.map((f) => f.path)).toEqual(family.folders.map((f) => f.path));
  expect(copy.limits).toEqual(family.limits);
  // The copy is valid: its folder and website ids are new.
  expect(validateConfig(added.config).ok).toBe(true);
  copy.limits.length = 0;
  expect(family.limits.length).toBe(4); // a real copy

  const starred = makeDefaultScreen(added.config, added.id);
  expect(starred.home_screens.filter((s) => s.default).map((s) => s.id)).toEqual([added.id]);
  expect(validateConfig(starred).ok).toBe(true);

  expect(removeHomeScreen(added.config, added.id).home_screens.length).toBe(2);
  expect(removeHomeScreen(added.config, "family")).toBe(added.config); // not the default one

  expect(cleanScreenName("  Kids\u0007 ")).toBe("Kids");
  expect(cleanScreenName("   ")).toBeNull();
  expect(cleanScreenName("x".repeat(31))).toBeNull();
});

test("version 1 becomes one home screen", () => {
  const v = validateConfig({
    version: 1,
    home: { title: "Kino" },
    folders: [{ id: "m", name: "M", path: "/m", video: true }],
    parental: { pin_backoff_doubling: false, limits: [{ type: "budget", minutes: 60, scope: { kind: "every_day" } }] },
    programs: { pong: { enabled: true } },
  });
  if (!v.ok) throw new Error(v.error);
  expect(v.config.version).toBe(2);
  const s = v.config.home_screens[0]!;
  expect([s.id, s.name, s.default]).toEqual(["home", "Home", true]);
  expect(s.home.title).toBe("Kino");
  expect(s.limits.length).toBe(1);
  expect(s.games.pong.enabled).toBe(true);
  expect(v.config.parental).toEqual({ pin_backoff_doubling: false });
});

test("the removed extensions option is ignored", () => {
  const v = validateConfig({ version: 1, folders: [{ id: "a", name: "A", path: "/x", video: true, extensions: ["pdf"] }] });
  expect(v.ok && v.config.home_screens[0]!.folders[0]).toEqual({ id: "a", name: "A", path: "/x", video: true, audio: false, images: false, remember_recent: true });
});

test("the example websites are valid", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.home_screens[0]!.websites.map((w) => [w.id, w.allow_subdomains])).toEqual([["kika", true], ["wiki", false]]);
  const w = validateConfig({ version: 1, websites: [{ id: "k", name: "K", url: "https://kika.de/" }] });
  expect(w.ok && w.config.home_screens[0]!.websites[0]!.allow_subdomains).toBe(true);
  expect(w.ok && w.config.home_screens[0]!.websites[0]!.show_logo).toBe(true);
  expect(v.ok && v.config.home_screens[0]!.websites[1]!.show_logo).toBe(false);
});

test("website domains like src/sites.rs", () => {
  expect(websiteDomain("https://www.kika.de/start", true)).toEqual({ host: "kika.de", subdomains: true });
  expect(websiteDomain("https://www.kika.de/", false)).toEqual({ host: "www.kika.de", subdomains: false });
  expect(websiteDomain("https://www.Müller.de/", true)).toEqual({ host: "xn--mller-kva.de", subdomains: true });
  for (const bad of ["http://127.1/", "https://[::1]/", "https://intranet/", "https://app.localhost/", "ftp://kika.de/"]) {
    expect(typeof websiteDomain(bad, true)).toBe("string");
  }
});

test("parental settings", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.home_screens[0]!.limits.length).toBe(4);
  expect(v.ok && v.config.home_screens[0]!.limits[1]).toEqual({
    type: "window",
    from: "07:00",
    until: "19:30",
    scope: { kind: "weekdays", days: ["mon", "tue", "wed", "thu", "fri"] },
  });
  const week = validateConfig({
    version: 1,
    parental: { limits: [{ type: "budget", minutes: 2000, scope: { kind: "this_week", week_of: "2026-11-02" } }] },
  });
  expect(week.ok).toBe(true);
  const def = validateConfig({ version: 1 });
  expect(def.ok && def.config.parental).toEqual({ pin_backoff_doubling: true });
});

test("home title", () => {
  const v = validateConfig(example);
  expect(v.ok && v.config.home_screens[0]!.home).toEqual({ title: "Family Cinema", show_title: true, language: "de", theme: "dark", wallpaper: null, wallpaper_blur: 24, search: true });
  expect(v.ok && v.config.home_screens[1]!.home.theme).toBe("light");
  expect(v.ok && v.config.home_screens[1]!.home.search).toBe(false);
  const w = validateConfig({ version: 1, home: { show_title: false } });
  expect(w.ok && w.config.home_screens[0]!.home).toEqual({ title: "curator", show_title: false, language: "auto", theme: "dark", wallpaper: null, wallpaper_blur: 0, search: false });
});

test("theme and wallpaper", () => {
  const wallpaper = `${"0123456789abcdef".repeat(2)}.avif`;
  const v = validateConfig({ version: 1, home: { theme: "light", wallpaper, wallpaper_blur: 0 } });
  expect(v.ok && v.config.home_screens[0]!.home).toEqual({ title: "curator", show_title: true, language: "auto", theme: "light", wallpaper, wallpaper_blur: 0, search: false });
  // What was validated comes back the same.
  const again = v.ok && validateConfig(JSON.parse(JSON.stringify(v.config)));
  expect(again && again.ok && again.config).toEqual(v.ok && v.config);
  for (const name of ["a".repeat(32) + ".jpg", "f".repeat(32) + ".png", "0".repeat(32) + ".webp"]) {
    expect(validateConfig({ version: 1, home: { wallpaper: name, wallpaper_blur: 100 } }).ok).toBe(true);
  }
  expect(validateConfig({ version: 1, home: { wallpaper: null } }).ok).toBe(true);
});

test("tile pictures of programs and emulators", () => {
  const image = `${"0123456789abcdef".repeat(2)}.webp`;
  const v = validateConfig({
    version: 2,
    home_screens: [
      {
        id: "a",
        name: "A",
        default: true,
        programs: [
          { id: "p", name: "P", command: "x", image },
          { id: "q", name: "Q", command: "x", image: null },
        ],
        emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image }],
      },
    ],
  });
  expect(v.ok).toBe(true);
  if (!v.ok) return;
  const screen = v.config.home_screens[0]!;
  expect(screen.programs[0]!.image).toBe(image);
  expect("image" in screen.programs[1]!).toBe(false);
  expect(screen.emulators[0]!.image).toBe(image);
});

test("paths are checked like on the Rust side", () => {
  for (const ok of ["/", "/a", "/srv/media movies/x.y", "/a/.hidden"]) expect(isNormalizedAbsolutePath(ok)).toBe(true);
  for (const bad of ["", "a", "/a/", "//a", "/a/./b", "/a/..", "/a/../b", "/a\0b"]) expect(isNormalizedAbsolutePath(bad)).toBe(false);
});

test("missing fields take defaults", () => {
  const v = validateConfig({ version: 1 });
  expect(v).toEqual({ ok: true, config: defaultConfig() });
  const w = validateConfig({ version: 1, discs: { enabled: false } });
  expect(w.ok && w.config.home_screens[0]!.discs).toEqual({ ...defaultConfig().home_screens[0]!.discs, enabled: false });
});

// Keep in sync with `rejects_bad_configs` in src/config.rs.
const BAD: unknown[] = [
  { version: 2 },
  {},
  { version: 1, unknown: true },
  { version: 1, discs: { enabeld: true } },
  { version: 1, discs: { audio_languages: ["de"] } },
  { version: 1, discs: { audio_languages: ["DEU"] } },
  { version: 1, discs: { audio_languages: ["deu", "deu"] } },
  { version: 1, discs: { enabled: "yes" } },
  { version: 1, discs: { audio_languages: "deu" } },
  { version: 1, discs: { audio_languages: Array(11).fill(0).map((_, i) => `a${String.fromCharCode(97 + i)}a`) } },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x" }] },
  { version: 1, folders: [{ id: "A", name: "A", path: "/x", video: true }] },
  { version: 1, folders: [{ id: "-a", name: "A", path: "/x", video: true }] },
  { version: 1, folders: [{ id: "a", name: "", path: "/x", video: true }] },
  { version: 1, folders: [{ id: "a", name: " A", path: "/x", video: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "x", video: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x/../etc", video: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x/", video: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x//y", video: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x", video: true, write: true }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x", extensions: ["pdf"] }] },
  { version: 1, folders: [{ id: "a", name: "A", path: "/x", video: true }, { id: "a", name: "B", path: "/y", audio: true }] },
  { version: 1, websites: [{ id: "a", name: "A" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "http://localhost:8787/" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://192.168.1.1/" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://box.local/" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "file:///etc/passwd" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "kika.de" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://user:pw@kika.de/" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://kika.de/", allow_subdomains: "yes" }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://kika.de/", show_logo: 1 }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://kika.de/", extra: 1 }] },
  { version: 1, websites: [{ id: "a", name: "A", url: "https://a.de/" }, { id: "a", name: "B", url: "https://b.de/" }] },
  { version: 1, home: { title: "" } },
  { version: 1, home: { title: " Kino" } },
  { version: 1, home: { title: "a\u0007b" } },
  { version: 1, home: { show_title: "no" } },
  { version: 1, home: { language: "fr" } },
  { version: 1, home: { language: "DE" } },
  { version: 1, home: { language: 1 } },
  { version: 1, home: { logo: "x" } },
  { version: 1, home: { theme: "blue" } },
  { version: 1, home: { theme: "Dark" } },
  { version: 1, home: { theme: 1 } },
  { version: 1, home: { theme: null } },
  { version: 1, home: { wallpaper: "../a.jpg" } },
  { version: 1, home: { wallpaper: "abc.jpg" } },
  { version: 1, home: { wallpaper: `${"a".repeat(32)}.gif` } },
  { version: 1, home: { wallpaper: `${"a".repeat(32)}.JPG` } },
  { version: 1, home: { wallpaper: `${"A".repeat(32)}.jpg` } },
  { version: 1, home: { wallpaper: `${"a".repeat(31)}.jpg` } },
  { version: 1, home: { wallpaper: `${"a".repeat(33)}.jpg` } },
  { version: 1, home: { wallpaper: `/x/${"a".repeat(32)}.jpg` } },
  { version: 1, home: { wallpaper: `${"a".repeat(32)}.jpg\n` } },
  { version: 1, home: { wallpaper: "" } },
  { version: 1, home: { wallpaper: 5 } },
  { version: 1, home: { wallpaper_blur: 101 } },
  { version: 1, home: { wallpaper_blur: -1 } },
  { version: 1, home: { wallpaper_blur: 2.5 } },
  { version: 1, home: { wallpaper_blur: "10" } },
  { version: 1, home: { wallpaper_blur: null } },
  { version: 1, home: { search: "yes" } },
  { version: 1, home: { search: 1 } },
  { version: 1, home: { search: null } },
  { version: 1, parental: { pin_hash: "1234" } },
  { version: 1, parental: { pin_hash: "$argon2id$x", pin_length: 3 } },
  { version: 1, parental: { pin_hash: "$argon2id$x", pin_length: 9 } },
  { version: 1, parental: { pin_length: 4 } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 0, scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 1441, scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60 }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "today", date: "2026-13-01" } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "weekdays", days: [] } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "weekdays", days: ["mon", "mon"] } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "weekdays", days: ["monday"] } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "this_week", week_of: "2026-11-03" } }] } },
  { version: 1, parental: { limits: [{ type: "window", until: "7pm", scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "window", from: "19:00", until: "18:00", scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "window", until: "24:00", scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "nap", scope: { kind: "every_day" } }] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: { kind: "every_day", x: 1 } }] } },
  { version: 1, screensaver: { mode: "matrix" } },
  { version: 1, screensaver: { mode: "Title" } },
  { version: 1, screensaver: { idle_minutes: 0 } },
  { version: 1, screensaver: { idle_minutes: 241 } },
  { version: 1, screensaver: { idle_minutes: 1.5 } },
  { version: 1, screensaver: { aerial_quality: "8k" } },
  { version: 1, screensaver: { aerial_videos: ["../x"] } },
  { version: 1, screensaver: { aerial_videos: ["a.b"] } },
  { version: 1, screensaver: { aerial_videos: [""] } },
  { version: 1, screensaver: { aerial_videos: ["a", "a"] } },
  { version: 1, screensaver: { aerial_videos: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11"] } },
  { version: 1, screensaver: { aerial_videos: [1] } },
  { version: 1, screensaver: { urls: [] } },
  { version: 1, games: { pong: { enabled: "yes" } } },
  { version: 1, games: { pong: { computer_level: "expert" } } },
  { version: 1, games: { pong: { points_to_win: 2 } } },
  { version: 1, games: { pong: { points_to_win: 22 } } },
  { version: 1, games: { pong: { sound: true } } },
  { version: 1, games: { chess: {} } },
  { version: 1, games: [] },
  { version: 1, games: { pong: [] } },
  { version: 1, games: { bricks: { enabled: 1 } } },
  { version: 1, games: { bricks: { lives: 0 } } },
  { version: 1, games: { bricks: { lives: 100 } } },
  { version: 1, games: { bricks: { sound: "on" } } },
  { version: 1, games: { bricks: { speed: 2 } } },
  { version: 1, games: { bricks: [] } },
  { version: 1, programs: [] },
  { version: 1, programs: { pong: { points_to_win: 2 } } },
  { version: 1, programs: { chess: {} } },
  { version: 1, home: [] },
  { version: 1, discs: [true] },
  { version: 1, parental: [] },
  { version: 1, screensaver: ["title"] },
  { version: 1, folders: [["a", "A", "/x", true]] },
  { version: 1, websites: [[]] },
  { version: 1, parental: { limits: [["budget", 60]] } },
  { version: 1, parental: { limits: [{ type: "budget", minutes: 60, scope: ["every_day"] }] } },
  // Version 2: home screens.
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { blocks: { start_level: 10 } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { blocks: { enabled: 1 } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { blocks: { speed: 1 } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { blocks: [] } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { dodger: [] } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { dodger: { enabled: 1 } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { dodger: { sound: "on" } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { dodger: { music: "on" } } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, games: { dodger: { speed: 1 } } }] },
  { version: 2 },
  { version: 2, home_screens: [] },
  { version: 2, home_screens: [{ id: "a", name: "A" }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }, { id: "b", name: "B", default: true }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }, { id: "a", name: "B" }] },
  { version: 2, home_screens: [{ id: "A", name: "A", default: true }] },
  { version: 2, home_screens: [{ id: "a", name: "", default: true }] },
  { version: 2, home_screens: [{ id: "a", name: "A name that is much too long for it", default: true }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, pin: "1" }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, folders: [{ id: "f", name: "F", path: "/f", video: true }] }, { id: "b", name: "B", folders: [{ id: "f", name: "F", path: "/g", video: true }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, websites: [{ id: "w", name: "W", url: "https://a.de/" }] }, { id: "b", name: "B", websites: [{ id: "w", name: "W", url: "https://b.de/" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, limits: [{ type: "budget", minutes: 0, scope: { kind: "every_day" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, discs: [] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, limits: [["budget"]] }] },
  { version: 2, home_screens: [["a"]] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], statistics: { keep_days: 0 } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], statistics: { keep_days: 3651 } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], statistics: { enabled: "yes" } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], statistics: [] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], power: { enabled: "no" } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], power: { x: 1 } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], power: [] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], keep_saves: "yes" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc", resume: 1 } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "c64" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "Z", path: "/g" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "c", path: "/g" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "CC", path: "/g" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "g" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/a\"b" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }, { letter: "C", path: "/g" }] } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], autostart: "..\\x.exe" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], autostart: "a\"b" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], startup_script: "[sdl]" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], startup_script: "a\tb" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: { drives: [{ letter: "C", path: "/g" }], x: 1 } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "dos", dos: [] }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image: "../a.png" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", image: "../a.png" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image: "0123456789abcdef0123456789abcdef.avif" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", image: "0123456789abcdef0123456789abcdef.avif" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image: "0123456789abcdef0123456789abcdef.gif" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", image: "0123456789abcdef0123456789abcdef.gif" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image: 5 }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", image: 5 }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc" }, image: "" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", image: "" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.exe" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "a.sfc" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc", filter: "blur" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc", aspect: "21_9" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: { rom: "/a.sfc", integer_scale: "yes" } }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, emulators: [{ id: "e", name: "E", system: "snes", snes: [] }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "bin/x" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "./x" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "-x" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "dosbox -fullscreen" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "/a/../x" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x\ny" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", args: "-a" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", args: ["a\nb"] }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", working_dir: "games" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", icon: "dragon" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x", shell: true }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, programs: [{ id: "p", name: "P", command: "x" }, { id: "p", name: "Q", command: "y" }] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: 1 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: 601 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: -5 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: 2.5 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: "5" } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { transition: "zoom" } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { transition: null } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { shuffle: "yes" } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { endless: 1 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { ken_burns: null } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { speed: 3 } }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: [] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: null }] },
  { version: 1, slideshow: { endless: true } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: "zdf" }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: {} }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: [1] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: ["ZDF"] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: ["../zdf"] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, tv: ["zdf", "zdf"] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, radio: ["-a"] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, radio: ["wdr-2", "wdr-2"] }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true, radio: null }] },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], parental: { limits: [] } },
  { version: 2, home_screens: [{ id: "a", name: "A", default: true }], folders: [] },
  { version: 3, home_screens: [{ id: "a", name: "A", default: true }] },
  "not an object",
  null,
  [],
];

test("slideshow settings", () => {
  const v = validateConfig(example);
  expect(v.ok).toBe(true);
  if (!v.ok) return;
  expect(v.config.home_screens[0]!.slideshow).toEqual({ interval_secs: 8, endless: true, shuffle: false, transition: "fade", ken_burns: true });
  expect(v.config.home_screens[1]!.slideshow).toEqual({ interval_secs: 0, endless: false, shuffle: false, transition: "none", ken_burns: false });
  for (const ok of [0, 2, 600]) {
    expect(validateConfig({ version: 2, home_screens: [{ id: "a", name: "A", default: true, slideshow: { interval_secs: ok } }] }).ok).toBe(true);
  }
});

// Wrapped in [ ] because test.each spreads array entries into arguments.
test.each(BAD.map((input) => [input]))("rejects %p", (input) => {
  expect(validateConfig(input).ok).toBe(false);
});

test("the old folders (familynovice) are taken over once", async () => {
  const { mkdtempSync, mkdirSync, writeFileSync, existsSync, readFileSync } = await import("node:fs");
  const { join } = await import("node:path");
  const { migrateOldFolders } = await import("../src/files");
  const home = mkdtempSync("/tmp/curator-migrate-");
  mkdirSync(join(home, ".config", "familynovice"), { recursive: true });
  writeFileSync(join(home, ".config", "familynovice", "config.json"), JSON.stringify({ version: 1, home: { title: "familynovice" } }));
  mkdirSync(join(home, ".cache", "familynovice", "aerial"), { recursive: true });
  mkdirSync(join(home, ".local", "share", "curator"), { recursive: true });
  mkdirSync(join(home, ".local", "share", "familynovice"), { recursive: true });
  await migrateOldFolders(home, {});
  expect(existsSync(join(home, ".config", "familynovice"))).toBe(false);
  expect(JSON.parse(readFileSync(join(home, ".config", "curator", "config.json"), "utf8")).home.title).toBe("curator");
  expect(existsSync(join(home, ".cache", "curator", "aerial"))).toBe(true);
  // Both there: nothing touched.
  expect(existsSync(join(home, ".local", "share", "familynovice"))).toBe(true);
});
