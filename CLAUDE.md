# CLAUDE.md

This file gives Claude Code guidance for working in this repository.

## Project overview

**curator** turns an ordinary Linux computer into a family-friendly media center. The target
users are families, including children and non-technical adults, so simplicity, safety and
reliability matter more than power-user features.

It has two parts:

1. **Media center UI (Rust):** a native, fullscreen desktop application. It is the only thing
   family members see and use. It shows a row-based home screen, similar to streaming services,
   with the most important functions and apps.
2. **Admin web interface (Bun + React):** a browser-based admin tool that parents use to set
   everything up. It writes the JSON config files and then applies them to the running media
   center app (reload, or restart if needed).

### Deployment target

- The media center is meant to run under a **dedicated Linux user account that only runs this
  app** (autostarted on login, fullscreen). Family members never see the regular desktop.
- **Linux desktop only.** It must work on all major desktop environments (GNOME, KDE Plasma,
  Cinnamon, …) without depending on any one of them. Use freedesktop.org standards (XDG
  directories, D-Bus, UDisks2, `.desktop` autostart) and support both Wayland and X11. Avoid
  code paths specific to one desktop environment. If one can't be avoided, it must be optional
  and must fall back cleanly.

### Configuration

- Settings sections must be JSON objects on both sides (`config::settings_are_objects`:
  serde alone would also build a struct from a list).
- Config files are **JSON**, stored in `$XDG_CONFIG_HOME/curator/` of the media center's
  user account (falls back to `~/.config/curator/`). Resolve the path with the standard
  XDG rules (e.g. the `directories`/`dirs` crate in Rust), never hardcode `~/.config`.
- Usage data/statistics go into `$XDG_DATA_HOME/curator/` (default `~/.local/share/curator/`).
- The config schema is the contract between the two parts: `docs/config.schema.json`, with
  `docs/config.example.json` checked by the tests on both sides. Validation lives in
  `src/config.rs` (Rust) and `admin/src/config.ts` (TypeScript) and must accept and reject the
  same things (`rejects_bad_configs` / `rejects %p` test lists). Bump `version` for
  incompatible changes and update both sides together.
- Files in the config dir: `config.json` (media center settings, written by the admin
  interface) and `admin.json` (admin password hash, mode 0600, never read by the media center).
- `CURATOR_CONFIG_DIR` overrides the config directory on both sides (tests, later the
  hardened `/etc/curator/` setup).
- Missing `config.json`: defaults. Invalid at startup: locked-down settings (discs off),
  error reported via `status`. Invalid on reload: last valid config stays active.

> Status: early stage. Implemented so far: the home screen with a Blu-ray tile, disc detection
> and Blu-ray playback (main movie / disc menu / resume / eject), the config file with live
> reload over the control socket, and a first admin interface (password, disc settings).
> Update this file as more gets decided.

## Non-destructive: read-only media access

curator is a **non-destructive media center**. It never writes, moves, renames or deletes
anything outside its own folders:

- `$XDG_CONFIG_HOME/curator/` (config, admin password hash),
- `$XDG_DATA_HOME/curator/` (resume positions, later usage data),
- `$XDG_CACHE_HOME/curator/` (disc info, build files, player screenshots, game sounds and music),
- `$XDG_RUNTIME_DIR` / temp dir (sockets).

Media (discs, shared folders, everything else) is only ever **read**. Code that touches media
uses read-only operations (`read_dir`, `metadata`, open for reading); no create/write/rename/
remove calls on media paths, and no "convenience" features that change files (thumbnails next
to media, playlists, tags, deleting). Players and viewers we start must not write next to the
media either: mpv gets `--screenshot-dir` and `--watch-later-dir` inside our cache, VLC gets
`--snapshot-path` inside our cache. The only exception touching a device is ejecting a disc
(and unmounting it for that), which doesn't change any file.

## Features

### Media center UI (native, Rust)

- **Home screen:** horizontal rows/shelves of large tiles (e.g. "Discs", "Websites", "Apps",
  "Recently used"). Only the most important functions are on the first screen. Use our own visual
  design; don't copy any existing product's look.
- **Title (implemented):** the text in the top-left corner (`home.title`, default
  "curator") can be changed or hidden (`home.show_title`) in the admin interface.
- **Theme and wallpaper (implemented, per home screen, `home.theme` / `home.wallpaper` /
  `home.wallpaper_blur`):** dark (default) or light (`src/theme.rs`: the colors are
  functions, `theme::text()` …, set per frame by `App::paint_background`; games, the picture
  viewer and the gamepad setup always stay dark; text on the accent color is white,
  `theme::on`). Wallpaper: uploaded in the admin panel (Home screen tab, `POST
  /api/wallpaper`, raw body ≤ 10 MiB, type by magic bytes only: JPEG/PNG/WebP/AVIF; stored
  as `<32 hex>.<ext>` in `$XDG_DATA_HOME/curator/wallpapers/`, never overwritten; preview
  `GET /api/wallpaper/:file`; unreferenced files older than a day are removed on save,
  `admin/src/wallpapers.ts`). The media center (`src/wallpaper.rs`, in a thread) cuts it to
  cover the screen (≤ 4K, EXIF orientation, decode limits), blurs it by `wallpaper_blur`
  (CSS-like standard deviation in px of a 1080p screen, 0–100, default 0 = sharp; blurred
  ones are made at ½ size) and makes the tiles' glass copy at ¼ size, blurred twice as much,
  at least 24 px (`wallpaper::glass_blur`, not configurable). AVIF goes through mpv (`--vo=image`) to a PNG in `$XDG_CACHE_HOME/curator/
  wallpapers/` once (the `image` crate would need a native AV1 decoder). Tiles, folder rows
  and menus become frosted glass (`theme::fill_box`: the blurred copy behind the box,
  tinted, thin edge); a selected row stays solid. A missing or unreadable file: plain
  background (logged).
- **Search (implemented, v1: file and folder names, `home.search`, per home screen, off by
  default; admin: Home screen tab, with "Rebuild the search index"):** a magnifier button
  left of the other round buttons opens `Screen::Search`: an on-screen keyboard (7 × 6
  characters a–z äöüß 0–9, then Space / ⌫ / Clear; remote, gamepad, mouse) and typing on a
  keyboard (Space types, Backspace deletes, Back with nothing typed leaves); results on the
  right. Matching (`src/search.rs`): case-insensitive, every word somewhere in folder name +
  subfolders + name, any order; entries with all words in their own name first, at most 200.
  Only this home screen's folders (that are available). Opening: a folder in the browser,
  a file from its folder (checked again with `Browse::open`; videos ask resume etc.); back
  returns to the search (`Browse::search`). **Index:** per folder, only names, built in a
  background thread with the browser's rules (`library::list`: filter, no hidden names,
  symlinks only inside, each real folder entered once, ≤ 300 000 names, depth ≤ 40) into
  `$XDG_CACHE_HOME/curator/search/<folder id>.json`; `App::sync_search` every 10 s compares
  the config (folders of all home screens with search on) by path + filter: new or changed
  folders, indexes older than a day, and `reindex` on the control socket (admin
  `POST /api/search/reindex`) rebuild; gone folders' files are deleted; an unreadable folder
  is tried again after 5 min. `status` reports `search` for the admin panel. (~180 000
  names: 10 s to build, 12 ms per search.) Later: apps, websites, discs; typo tolerance.
- **Home screens (implemented, config version 2, `home_screens`):** like profiles: each has
  a short name, its own home settings, discs, folders, websites, games and time limits.
  Shared: PIN, screensaver, statistics, remote. Exactly one is the default (★). Folder and
  website ids are unique across home screens (keys of `recent.json` and the logos); a new
  one is a copy of the default with new ids (`addHomeScreen`). `config::View` is the active
  one's settings under the old field names. A version-1 file is read and converted into
  one screen `home` ("Home"); `usage.json` from before moves there too. Usage time, unlock
  and the parent's lock are per home screen (`usage::ScreenUsage`); wrong PIN tries are
  shared; the active one is stored (`Stored.active`), so a restart can't switch to a less
  restricted one. Switching: admin panel → Status (`switch_home_screen`) or on the TV (button
  left of the power button, only with more than one; asks for the PIN via
  `LockView::for_purpose`). A lock on the new home screen found within 10 s of that PIN
  (`App::pin_switched`) opens straight at the unlock choices: no second PIN. Admin: bar above the per-home-screen tabs (select, New, Rename,
  Make default, Delete), preset to ★; Status and Time limits use the same selection.
- **AirPlay (implemented, `src/airplay.rs`):** UxPlay (apt `uxplay`, GPL, own process
  like the players; decided over shairplay-rust, which is audio-only so far, LGPL, young,
  and has FairPlay code of unclear origin, and shairport-sync, audio-only and AirPlay 1 in
  Ubuntu 24.04). A round AirPlay button on the home screen (between search and home
  screens, only when `uxplay` is in PATH) switches it on/off; **off at every start**, not in
  the config, **no PIN** (decided). While on, UxPlay runs unless the lock screen, the exit
  PIN, a player/website/program or the remote/gamepad setup is in front
  (`App::sync_airplay`, from `poll_background`, so also while covered); it is restarted
  30 s after a crash. Name: the home screen's title (`network_name`), `-nh -d -vsync no` (frames shown as they arrive: UxPlay's advice for a Mac's screen),
  `-vs waylandsink` without X11 (then no `-fs`: waylandsink's `fullscreen` fails under cage
  with "Window has no size set" and ends the session, sound too; a Mac's Apple Music
  starts a video session as well; cage makes the window fullscreen anyway), else `-fs`; `UXPLAYRC` = an empty file in
  `$XDG_CACHE_HOME/curator/airplay/` (no `~/.uxplayrc`; no `-key`/`-reg`/`-dacp` files).
  Connections come from its log on stdout (line-buffered via `stdbuf -oL`): "Open
  connections: N" (debug level only, hence `-d`), "connection request from <name> (…)",
  mirroring from "Begin streaming to GStreamer video pipeline" until "raop_rtp_mirror tcp
  socket is closed". While connected: usage time counts (also on the home screen and
  under the screensaver), no screensaver, statistics category `airplay` (the client's
  name); while mirroring our window goes below UxPlay's (`keep_player_in_front`), and the
  remote's return/home button or Esc (device; `RemoteMap::ends_mirroring`) or holding home ends it (read in `while_covered`: `logic` counts mirroring as covering) (UxPlay is stopped and
  started again without the client). mDNS needs avahi-daemon (`setup.sh` / `install.sh`
  install `uxplay gstreamer1.0-plugins-good gstreamer1.0-plugins-bad avahi-daemon`).
  Fixed ports with `-p` (UxPlay picks random ones otherwise): TCP 7000/7001/7100, UDP
  6000/6001/7011 (firewall: see "Firewall" below).
  **Song card (audio only):** UxPlay prints a song's metadata after
  "====Audio Metadata====" ("Title: ", "Artist: ", "Album: "; `State::track`, a new
  header starts a new song, gone when connections drop to 0; songs are not logged) and
  writes the cover to `$XDG_CACHE_HOME/curator/airplay/cover` (`-ca`, removed at start; read
  after its "coverart size … written" line, decoded in the reader thread, the 1-pixel
  placeholder ignored). `App::airplay_card` shows them as a card over the home screen,
  folder browser, favorites, music and radio (not over games, pictures, search or open
  menus; not while mirroring); it takes all input while shown: "Hide" (also Back or a
  click beside it; the music goes on and the menus can be used) and "Turn AirPlay off".
  Hidden until the client disconnects; OK on the AirPlay button shows it again. UxPlay
  lines with error / failed / could not go to our log as warnings. A restart / exit stops
  UxPlay and waits for it (`AirPlay::stop_now` in `stop_all_now`): the `exec` kept the old
  UxPlay running, so the new one failed with "Error initialising socket 98" (ports in use)
  and nothing was received. That message (or "Is another instance") marks it broken:
  stopped, tried again after 30 s.
  Checked with a MacBook (macOS 26.5): mirroring with sound, and the Mac's system sound
  (Control Center → Sound) work. **The macOS Music app doesn't** (known limit, decided not
  to work around): it contacts the announced AirPlay port 7001, which UxPlay doesn't serve
  (announcing 7000 instead, `-p tcp 7100,7000,7000`, lets it through), and then sends a
  FairPlay setup with a version other than 3, which UxPlay refuses (`fairplay_setup`, same
  in 1.73.7) → "not compatible with this version of Music". iPhone not tried yet.
- **Usage statistics (implemented, `statistics` in config.json, `src/stats.rs`, admin:
  Parental control → Usage):** off by default. `Recorder::update` every frame with "what is
  in front" (`App::current_activity`: disc, video file, music track, pictures folder,
  website, game; none on menus or the lock screen); one JSON line per activity (≥ 5 s) when
  it ends, in `$XDG_DATA_HOME/curator/statistics/<YYYY-MM-DD>.jsonl`. Days older than
  `keep_days` are deleted at start and on unlock. The admin panel reads them
  (`admin/src/statistics.ts`, grouped by `usage-summary.ts`) and can delete them all.
- **PIN and time limits (implemented, v1):**
  - PIN: 4–8 digits, set/changed/removed in the admin panel (`POST`/`DELETE /api/pin`), stored
    only as argon2id hash (`parental.pin_hash`, Bun.password); the hash never goes to the
    browser (`GET /api/config` returns `pinSet`), a normal `PUT /api/config` keeps it and may
    not set it. The media center verifies with the `argon2` crate (`src/pin.rs`, tested
    against a real Bun hash) in a thread.
  - `parental.pin_length` (4–8, set with the PIN, also never sent to the browser): the lock
    screen shows that many dots and checks the PIN as soon as the last digit is entered (no
    OK needed). Every check counts as a try, so there is no checking of partial PINs.
  - Wrong PIN: wait 5 s; with `pin_backoff_doubling` (default on) 5, 10, 20, 40 s … (max 1 h).
    Failures and the waiting time are persisted, so a restart doesn't reset them.
  - Limits (`limits` of each home screen, `src/limits.rs`, pure + tested): time **budget** (minutes) or
    time **window** (`from` optional, `until`), each for **today** (stores the date),
    **weekdays**, **this week** (stores the Monday; a week budget counts the whole week) or
    **every day**. Most specific wins: today > weekdays > this week > every day; a week budget
    applies in addition to a day budget.
  - Usage (`src/usage.rs`, `$XDG_DATA_HOME/curator/usage.json`, last 60 days) counts only
    while something is open or within 60 s after the last input (an idle home screen doesn't
    use up time). The UI evaluates the limits every second.
  - Time up / outside the window / locked by a parent: players, music and websites are stopped
    and the lock screen appears (`src/lock.rs`): number pad (remote arrows + OK, digit keys,
    mouse); after the right PIN: "15 min" / "30 min" / "45 min", 1 / 2 more hours or rest of today. Without a PIN:
    "A parent can unlock it in the admin panel". In the last 5 minutes a countdown ("Time left 4:32",
    red in the last minute) shows in the top-right corner.
  - Lock button (padlock, top right of the home screen, always shown; without a PIN only the
    admin panel unlocks again): locks at
    once; reachable with "up" from the top row. A timed unlock (15 min … 2 h) over a parent's
    lock ends locked again (`limits::evaluate`: an unlock beats the parent's lock while it
    lasts); "rest of today" lifts it.
  - Admin panel → Parental control → Status: locked/unlocked, used today, time left, unlock
    (15 / 30 / 45 min, 1 / 2 h, rest of today), "End unlock" (back to the time limits, or to the parent's lock it was given over) and "Lock now" (control socket `unlock` / `end_unlock` / `lock`).
- **Media keys (implemented):** next / previous / play-pause / stop of remotes and keyboards.
  Desktops grab these keys and send them to MPRIS players, so the media center is one
  (`src/mpris.rs`, `org.mpris.MediaPlayer2.curator` via `zbus` 5 blocking API;
  `PlaybackStatus` follows the screen). Without MPRIS, Mint shows "unavailable". In the kiosk
  session the keys reach the window directly (egui `Key::Media*`). Music: next/previous
  track, pause, stop; pictures: next/previous; videos (mpv, via its IPC socket): chapters,
  pause; Stop closes the player. mpv's own NEXT/PREV bindings also jump chapters.
- **Air-mouse remotes** (tested: "HAOBO Technology USB Composite Device"): arrows are arrow
  keys, OK is a left click, **return is a right click**. So a right click means "back":
  media center (`Keys.back`), mpv (`MBTN_RIGHT quit`), website window (leave page
  fullscreen → previous page → close on the first page; WebKit's context menu is off).
- **Remote calibration (implemented, `src/remote.rs`):** many remote buttons never reach a
  window: X11 can't deliver key codes > 247 (e.g. `KEY_SELECT` 353 = OK outside pointer mode
  on the HAOBO remote, USB 4842:0001), egui drops keys it doesn't know. So the media center
  also reads input devices directly (`/dev/input/event*`, read-only, never grabbed, hotplug
  every 3 s). Access only to the remote: `scripts/remote-access.sh` writes
  `/etc/udev/rules.d/70-curator-remote.rules` (`TAG+="uaccess"` by USB id; logind gives
  the active session's user an ACL); not the `input` group (that would expose every keyboard).
  Calibration (admin → Home screen & media → Remote → control socket `calibrate_remote` →
  `Screen::Calibrate`): OK, Back, Home, arrows, Play/Pause, Next, Previous; each press is
  gathered for 300 ms from the device and the window, a button already used is refused,
  10 s without a press skips. Saved to `$XDG_DATA_HOME/curator/remote.json`. **No double
  actions:** a button whose press also reached the window stays the window's (its key names
  are added as extra bindings); device codes act only for buttons the window doesn't get,
  and only while our window has focus. Without calibration: KEY_OK/KEY_SELECT = OK, KEY_NEXT/KEY_PREVIOUS (407/412) = next/previous. Calibrated HAOBO remote (non-pointer mode): OK 353, back 158, home 172, play/pause 164, next 163, previous 165; Cinnamon swallowed 163-165 (neither window nor MPRIS got them), so they are read from the device.
  KEY_HOMEPAGE = home. Holding home works through the device also while a player/website
  (including VLC) is in front. `status` reports the readable devices and learned buttons.
- **Home button (implemented):** holding the remote's home button (XF86HomePage; egui
  `Key::BrowserHome`, mpv `HOMEPAGE`, GDK `HomePage`) for 3 s stops everything and shows the
  home screen. Media center window: `App::home_button` / `go_home` (hint while held). mpv:
  `player::MPV_HOME_SCRIPT` (Lua, `--script`, tested via IPC `keydown`) quits with
  `player::EXIT_GO_HOME` (4); curator-web exits with the same code; the "Playing"
  screen then goes home instead of back to the folder. VLC (disc menus) has no hold
  detection. Not yet confirmed which key the tested remote sends for home.
- **Volume (implemented, `src/volume.rs`):** the remote's volume up/down/mute change the
  system volume of the default output (software volume; the HDMI receiver stays at a fixed
  level; HDMI-CEC to the receiver would need extra hardware, maybe later as an option):
  `wpctl` (PipeWire), else `pactl` (`LC_ALL=C`), in a worker thread with absolute values,
  5 % steps, never above 100 %, up/down unmute. Learned in the calibration (Volume up,
  Volume down, Mute). Our window: egui `Key::AudioVolume*` (+ learned window keys); device
  codes only for buttons the window doesn't get. While a player/website is in front: every
  volume button from the device (`RemoteMap::device_volume`). mpv/VLC don't change their own
  volume on these keys (`VOLUME_UP ignore` …, `--key-vol-up=Ctrl+Up` …). A desktop handles
  the standard keys (113–115) itself, so we skip them unless `CURATOR_KIOSK=1` (set by
  `curator-session`) or `XDG_CURRENT_DESKTOP` is empty. Feedback: bar at the bottom for
  2 s, and `show-text` in mpv. "No volume control found" if neither tool works.
- **Screensaver (implemented, `src/screensaver.rs`, `screensaver` in config.json):** after
  `idle_minutes` (default 10) without input on our own screens (never over a player, website
  or the calibration): **title** (moves slowly, bouncing; background black to dark gray,
  new color every minute, blended over 8 s) or **aerial** (mpv `player::screensaver_command`:
  no audio, shuffled, looped, `MPV_SAVER_INPUT_CONF` = every key quits; falls back to title
  without downloaded files). Any input ends it and does nothing else. Usage time doesn't count
  while it runs (except music). While a screensaver is set up, `src/inhibit.rs` keeps the
  computer from blanking (`org.freedesktop.ScreenSaver.Inhibit`, else
  `org.gnome.SessionManager.Inhibit` idle), so the TV keeps its signal. Aerial videos: list
  from AerialWindows/Aerial `videos.json` (only `https://sylvan.apple.com/…mov` used),
  downloaded by the admin (`admin/src/aerial.ts`, Apple Root CA pinned: `apple-root-ca.pem`)
  to `$XDG_CACHE_HOME/curator/aerial/<id>.<quality>.mov`: one at a time, `.part` then
  rename, size = Content-Length, QuickTime magic bytes, free space + 1 GB checked, 60 s stall
  abort; started on save (`PUT /api/config` → `Aerial.sync`) and at admin start; only files
  named like ours are deleted (not chosen any more; other quality once the new one is there;
  all when the mode isn't aerial). List cached a week (`catalog.json`, checked again when
  read), sizes via HEAD (`sizes.json`). Admin: Home screen & media → Screensaver
  (`GET /api/aerial?quality=…[&refresh=1]`).
- **Games row (implemented, `games` in config.json, admin: Home screen & media → Games):**
  built-in games. "Programs" (registered programs) is a separate tab and row; the
  games' old place `programs.pong` is still read (if `games` is missing) and written as
  `games` (`Config::legacy_programs`, `validateConfig`).
- **Ping Pong (`games.pong`):** `src/pong.rs`: field 16 × 9,
  pure `Game::step` (wall/paddle bounces, steeper off the paddle's edge, +6 % per hit up to
  15 u/s, sub-steps against tunneling, serve to whoever lost the point), computer opponent
  (`computer_level` easy/normal/hard: speed, aiming error, reaction line; tested that hard >
  normal > easy), `points_to_win` 3–21. 1 player: every input moves the left paddle; 2
  players: 1st gamepad + W/S left, 2nd gamepad + arrows/remote right. Pause: Esc/back/
  start/select. No screensaver while a game runs; usage time counts.
- **Brick Breaker (`games.bricks`, `src/bricks.rs`):** our own game with the mechanics of
  the classic hand-held brick games (Alleyway): field 13 × 15; paddle left/right, faster
  while a button is held; ball served at 45° towards the paddle; only 15°/30°/45° (paddle
  middle steep, ends flat; bricks keep the angle; paddle corner lets it fall; "snap" =
  direction change < 0.15 s before the hit speeds it up); bricks 1/2/3 points, medium/dark
  raise the speed level; unbreakable bricks from stage 13; from stage 5 the ceiling halves
  the paddle (until cleared / ball lost); 8 own patterns × (still, sideways in whole-brick
  steps, down one row per paddle hit — too low bricks vanish without points) + a bonus
  stage after every three (ball passes through, no life lost, timer 60 s − 5 s each, ≥ 30 s,
  clearing gives 500 + 250 each, ≤ 1500); 32 stages then over again; 5 paddles, +1 per
  1000 points up to 10 000 (max 99; `games.bricks.lives` 1–99); 6 paddle hits without a brick change the angle. No names, characters, levels or look of the original.
- **Block Stacker (`games.blocks`, `src/blocks.rs`):** our own falling-block game (own name
  and look, no name, music or look of the original) with the classic hand-held's rules:
  10 × 18, one preview, no hold / hard drop / wall kicks, frames of 1/59.73 s, gravity table
  by level, soft drop 1 row / 3 frames (+1 point per row), auto-repeat 24 then 9 frames, 2
  frames entry, 93 with a line clear, 40/100/300/1200 × (level + 1), level up after (start ×
  10 + 10) lines then every 10. The piece randomizer is only similar to the original (fewer
  repeats of the last two). Modes: endless, 25 lines (height × 2 random rows), 2 players
  side by side (same pieces; double/triple/four send 1/2/4 rows with a common hole; 30 lines
  or the other topping out wins a round; first to 4 rounds).
- **High scores (`src/highscores.rs`, `$XDG_DATA_HOME/curator/highscores.json`):** top 10 per
  game (Brick Breaker, Block Stacker endless, Star Dodger), shared by all home screens. Name entry: up /
  down letter, left / right position, OK done; keyboards type; starts with the last name.
- **Star Dodger (`games.dodger`, `src/dodger.rs`):** our own game: 288 × 216 big-pixel
  picture at a whole number of screen pixels per game pixel, objects move in screen pixels
  (smooth), all drawn in code. Striped ball left/right past single balls coming down (each
  in another place and color than the one before; every 3rd aimed at the player); +1 level
  every 10 balls passed (1–99, fall speed 90 + 18 per level up to 9, then + 3 per level); one hit ends it. Beside the
  field, without labels: balls passed on the left, `m:ss.t` top right, the level big at the bottom right. High score list by
  balls passed with 3-letter names (`Scores::name_entry_of`); balls are lit spheres of big
  pixels (`ball_pixel`: light from the top right, round white reflection, a band that rolls
  as they fall); sound off by default (`games.dodger.sound`, switchable in the game's
  menus; only level up and game over); music likewise, independent of the sound
  (`games.dodger.music`, `src/music.rs`: our own tunes in `assets/music/*.mid`, built into
  the program; a small MIDI reader and chip-style synth make WAV files once in
  `$XDG_CACHE_HOME/curator/music/`, because Linux has no MIDI player without a synthesizer
  and sound bank; mpv loops them shuffled, without a window, through pauses, ending with
  the game; a parent-death signal stops it if the media center crashes); three star layers
  + moving grid.
  Not a copy of any original's name or screens.
- **Gamepads (implemented, `src/gamepad.rs`, read in `remote.rs`):** devices with joystick/
  gamepad buttons (`EVIOCGBIT`, 0x120–0x13f) also report `PadEvent`s: buttons and the
  axes X/Y/HAT0X/HAT0Y normalized with `EVIOCGABS` (SNES-style 0…255 d-pads, Xbox/PS sticks
  and hats alike). Access: systemd's `70-uaccess.rules` already tags joysticks for the
  active session. In menus (only while our window has focus): d-pad/stick = arrows (edges),
  B/circle/select = back, start = OK, every other button = OK. On the game screens with a
  gamepad connected, the mouse cursor hides after 2 s without mouse use (`hide_cursor`).
- **Just-opened screens:** a screen ignores OK and clicks for 350 ms after it opened
  (`App::just_opened`), and a tile's activation ends the frame: the click / OK that opened
  the disc's start options used to pick one of them at once.
- **Start options by long press (implemented, `src/long_press.rs`, pure + tested):** OK
  (Enter/Space, mouse/air-mouse button, the remote's device OK, a gamepad button) held for
  0.65 s on a video in a folder or an emulator tile opens a menu instead of starting; these
  items start on release (a bar on the tile/row shows the hold from 0.15 s; moving the
  selection cancels). After a long press the menu takes no OK until it is let go
  (`App::wait_release`). **Video** (`Screen::VideoChoose`, `VideoMenu`): resume / from the
  beginning (if played before), else Play; "Subtitles" (if any, also "No subtitles") and
  "Audio" (only with more than one) open a list of tracks. The tracks come from mpv itself
  (`src/tracks.rs`, `player::probe_tracks_command`: paused, no output devices, a Lua script
  `curator-tracks.lua` in the player cache prints `track-list` as JSON and quits, 15 s
  timeout, in a thread), with the same `--alang`/`--slang`, so it also sees subtitle files
  next to the video and preselects what mpv would play; a choice becomes `--aid`/`--sid`.
  **Emulator** (`Screen::EmulatorChoose`): "Continue game" / "Restart game" when there is
  something to continue (SNES: `resume` on and RetroArch's `<rom>.state.auto` exists,
  `emulator::snes_auto_state`; restart = `savestate_auto_load` off, the state is replaced at
  the end, battery saves stay. DOS: `keep_saves` on and a private copy exists; restart = a
  fresh copy, which drops the game's saves), otherwise only "Start game".
  **Watch to the end** (video menu, with a known length; no PIN needed, decided: it can
  only be chosen while the time isn't up, and it always ends locked): "Watch to the end,
  then lock" / "Watch from h:mm:ss to the end, then lock" unlocks for the rest of the video + 5 min
  (`usage::watch_to_end_secs`, so rewinding can't stretch it) and sets
  `ScreenUsage.lock_when_done`: as soon as no video plays any more (end, back, home button,
  crash) the home screen is locked (`Tracker::video_done`, checked in
  `track_usage_and_limits`); still set at the next start (restart, crash) = lock at once. A
  parent's own unlock clears it. The probe also reports the length (`CURATOR-DURATION`). A short press
  works as before. Menus (`paint_menu`) scroll when they are taller than the screen.
- **Languages (implemented, `src/i18n.rs`):** English and German. `home.language`: `auto`
  (default: `LC_ALL` / `LC_MESSAGES` / `LANG`, then the `LANGUAGE` list as in gettext;
  English if none is known), `en`, `de`; set in the admin panel (Home screen tab), applied
  live on reload. gettext style: the English text is the key, `tr!("Back")`,
  `tr!("Track {n} of {total}", n = …, total = …)` (named placeholders); the German table
  `DE` sits in the same file. Texts also sent to the admin panel (remote button labels,
  lock reasons) stay English in code (`tr_noop!`) and are translated where the TV draws them
  (`i18n::tr`, `describe_with`, `reason_text_with`). The test `every_text_is_translated`
  scans `src/` and `web/src/` for `tr!`/`tr_noop!` literals: a text without German entry,
  an unused entry or different placeholders fail. The website window gets `--lang`
  (`web/` includes `i18n.rs` via `#[path]`); mpv's home-hold hint is written into its Lua
  script in the current language. The admin panel itself is English only.
- **Touch/mouse:** folder browser, picture viewer and music player have a "‹ Back" button
  (no keyboard needed); the lock screen's number pad is clickable.
- **10-foot UI:** usable from the couch with a remote, gamepad or keyboard (mouse optional).
  Large targets, clear focus highlight, few choices per screen.

### Optical disc playback (DVD and Blu-ray, including copy-protected discs)

- Play DVDs and Blu-ray discs straight from the drive, including discs with copy protection
  (CSS on DVD; AACS and BD+ on Blu-ray).
- Expected libraries: `libdvdread`/`libdvdnav` + `libdvdcss` for DVD, and `libbluray` for
  Blu-ray. Blu-ray decryption comes from **MakeMKV** (see below).
- **Do not bundle or ship decryption keys, `KEYDB.cfg`, MakeMKV or other decryption libraries
  in this repository.** `scripts/setup.sh` downloads MakeMKV from makemkv.com at install time
  and builds it from source; everything else is loaded at runtime from the system. If
  something is missing, detect it and show a clear, friendly message instead of failing.
  The legality of circumventing copy protection differs between countries, so leave that
  decision to the user's installation.
- Detect inserted and ejected discs and offer playback automatically. Support disc menus where
  the backend allows it, and otherwise start the main title.

#### Blu-ray (implemented, v1)

- **Decryption:** MakeMKV's `libmmbd` stands in for `libaacs`/`libbdplus`. Players load it via
  the env vars `LIBAACS_PATH=libmmbd` and `LIBBDPLUS_PATH=libmmbd`, so no system library gets
  replaced. `libmmbd` calls `makemkvcon`, which needs a MakeMKV key in
  `~/.MakeMKV/settings.conf` of **every user that plays discs** (including the media center
  account).
- **Detection (`src/disc.rs`):** poll `/dev/sr*` every 2 s with the `CDROM_DRIVE_STATUS` ioctl
  (tray/disc state) and read udev properties (`udevadm info`: `ID_CDROM_MEDIA_BD`,
  `ID_FS_LABEL`, `ID_FS_UUID`). This is desktop independent and works without udisks.
  Later this could switch to a udev monitor instead of polling.
- **Disc analysis (`src/makemkv.rs`):** `makemkvcon -r --progress=-same info dev:/dev/srX`
  runs in the background (about 1–2 min for a BD+ disc) and returns the disc name and titles.
  Its `PRGC`/`PRGV` progress lines drive the progress shown on the tile. MakeMKV is silent
  for long stretches (decrypting, BD+), so the percentage is an estimate weighted by
  measured phase durations, and time moves the bar within a phase. The main movie is the longest
  title (≥ 20 min), then most chapters, then biggest size. Discs with "playlist obfuscation"
  can fool this, so a per-disc override is planned.
- **Tile:** the "Discs" row shows a Blu-ray tile with our own disc icon (not the Blu-ray
  logo). It's fully visible with the disc name when a Blu-ray is inserted, and semi-transparent
  (35 %) otherwise, with a hint such as "Insert a Blu-ray" or "Tray is open".
- **Disc id:** `<ID_FS_UUID>_<ID_FS_LABEL>`. The label alone isn't unique: the 2D and 3D
  discs of "Kubo and the Two Strings" both have `KUBO_TWO_STRINGS`.
- **Disc info cache (`src/store.rs`):** scan results are stored as JSON in
  `$XDG_CACHE_HOME/curator/discs/<disc id>.json`, so a known disc is ready right away.
  Playback still takes ~16 s to start, because libmmbd unlocks the disc again in the player.
- **Resume (`src/resume.rs`):** mpv gets `--input-ipc-server=$XDG_RUNTIME_DIR/curator-mpv.sock`.
  A thread observes `time-pos`/`duration`, saves every 5 s and when mpv exits, to
  `$XDG_DATA_HOME/curator/resume/<disc id>.json`. Resume is offered from 1 min on and
  dropped within the end credits: the last 5 min, but at most the last 10 % (short videos). Resuming passes `--start=<secs>`.
  Unix socket paths are limited to 107 characters.
- **Stopping playback:** Esc, Backspace and the back keys of remotes/gamepads/mice close mpv
  (`player::MPV_INPUT_CONF`, written to our cache and passed via `--input-conf`); VLC quits on
  Esc (`--key-quit=Esc`). On the media center's "Playing…" screen, Esc/Back (or a click; ignored
  during the first second, so the click/OK that started it doesn't stop it again) sends
  SIGTERM to the player and SIGKILL after 2 s, for players that are hung or not visible. The
  resume position survives both (saved on quit, and every 5 s while playing). When the disc
  leaves the drive (tray opened) during disc playback, the player is stopped the same way (VLC
  hung on read errors with a black fullscreen window otherwise).
- **Leftover `makemkvcon guiserver`:** libmmbd starts one per player; it makes its own process
  group and outlives the player, keeping the drive open (scans hang, eject fails).
  `player::stop_leftover_makemkv_servers` ends our user's orphaned guiservers (parent pid 1
  or a `systemd` manager) after a disc player exits and before a scan or eject.
- **Scan watchdog (`makemkv::scan`):** makemkvcon is killed after 5 min without output, after
  20 min in total, or when the disc is taken out (cancel flag; the scan is forgotten, so the
  disc is read again when it comes back).
- **Player in front:** while mpv/VLC runs, the media center sets its own window to
  `WindowLevel::AlwaysOnBottom` (window managers may open the player behind our fullscreen
  window); when the player exits: `Normal` + `Focus` (`ui::App::keep_player_in_front`).
- **mpv video output:** `--vo=gpu-next,gpu,sdl,x11`; `--cursor-autohide=always` (an air mouse
  never rests, so the default 1 s autohide never hid it), and no cursor over our "Playing…" screen
  (`ViewportCommand::CursorVisible(false)` while any player runs: cage keeps the image of the
  window the pointer was over until it moves, and egui's `CursorIcon::None` does nothing while
  it doesn't know the pointer position). Sound: mpv's videos get `PIPEWIRE_PROPS` with
  `media.role = "Music"` (`player::MPV_PIPEWIRE_PROPS`): WirePlumber stores volume / mute /
  output per role, and a bad saved "Movie" entry silenced every video while music played. Xv/VDPAU are skipped: without a usable GPU
  (e.g. over RDP, display `:10`) mpv hung on Xv with a tiny invisible window. VLC gets
  `--no-spdif` (decode the audio; HDMI passthrough failed), `--no-qt-privacy-ask` (no first-run dialog) and deinterlacing always on
  (`--deinterlace=1 --deinterlace-mode=yadif`; disc menus and extras are often interlaced).
- **Eject (`disc::eject`):** 1. `CDROM_LOCKDOOR` + `CDROMEJECT` ioctls. 2. If refused, unmount
  with `udisksctl` (desktop automount) and retry. 3. If still refused, run util-linux `eject`,
  which uses SCSI commands. Needed on the Pioneer BDR-UD04: after unmounting, the kernel
  keeps the door locked (`EBUSY`, other processes have the device open). Note: `CDROMEJECT`
  can return a **positive** SCSI status (e.g. 2 = CHECK CONDITION) instead of an error, so
  treat any non-zero result as failure.
- **Start options** (asked when the tile is activated, `src/player.rs`): "Resume from h:mm:ss"
  (only if played before), "Play movie" / "Play from beginning", "Disc menu", "Eject disc",
  "Back". In terms of the original wish list:
  - **(b) Play movie:** `mpv bd://mpls/<main playlist>`. Plays the main movie directly with no
    menus or trailers. Works reliably, apart from obfuscated discs.
  - **(c) Disc menu:** `vlc bluray:///dev/srX`. Starts the disc like a normal player, with
    menus (BD-J menus need Java + `libbluray-bdj`). Works on most discs; some BD-J menus fail.
  - **(a) Skip intros/warnings and jump straight to the menu:** not implemented yet. The disc
    itself forbids skipping during warnings (UOP masks), and libbluray enforces that. Plan:
    build libbluray from source with a patch that ignores UOP masks, then call
    "top menu" right after first play. Best effort: BD-J discs often only build their menu
    after the intro, so it won't work on every disc.
- Parental controls apply to discs too: respect DVD/Blu-ray parental levels where they exist,
  and let profiles block or require approval for disc playback.

### Folders (implemented, v1)

- The admin adds folders (e.g. a shared movie, music or photo folder). Each folder gets a name
  and chooses which media is visible: **videos**, **music** and/or **pictures** (fixed
  extension lists in `src/library.rs`). **Only these media files are ever shown**; other
  files (documents etc.) never appear. Picture formats are limited to what the built-in viewer
  can decode (JPEG, PNG/APNG, GIF, WebP, BMP, TIFF, and AVIF: mpv writes it as a PNG into a
  temporary folder in `$XDG_CACHE_HOME/curator/pictures/`, read and removed at once,
  `pictures::avif_png`; the `image` crate would need a native AV1 decoder).
- On the home screen, each folder is a tile in the "Folders" row. It can be browsed (subfolders
  plus visible files); hidden files (`.name`) are never shown. A folder that doesn't exist or
  can't be read is shown semi-transparent.
- **Admin → Folders:** clone, move up / down (the order on the TV), the path can be typed (it
  counts only if `/api/browse` can read it, otherwise the previous one comes back).
  `remember_recent` (default on) turns "Recently played" off per folder.
- **Recently played (`src/recent.rs`):** the folder's first page ends with a "Recently
  played" heading and the last 5 videos/music files played from it (newest first; label
  `subfolder › file`). Stored per folder id in `$XDG_DATA_HOME/curator/recent.json`
  (relative paths, 20 kept); music playing on through a folder counts once (the next track
  of the same folder replaces the previous one). Every item is checked again when shown
  (`library::file_entry`: no hidden names, inside the folder, filter allows it), so removed
  files or a changed filter never show. Opening one opens its own folder first, so back and
  next/previous track work there.
- **Start options (long press) for every file:** videos as before (`Screen::VideoChoose`, now
  also "Add to / Remove from favorites"); music and pictures `Screen::FileMenu` (Play / Show
  picture, "Slideshow from here" for pictures, favorite, Back). Starred files show a ★ on
  their row.
- **Favorites (`src/favorites.rs`, `$XDG_DATA_HOME/curator/favorites.json`):** folder id +
  subfolders + name + kind, `added` / `opened` (Unix s; updated when a starred file is
  opened: video start, music track, picture opened), at most 2000. The folders row starts
  with a "Favorites" tile once this home screen's folders have one (count cached in
  `App::favorites_tile`, cleared on toggles). `Screen::Favorites`: two filter buttons
  ("Show: All kinds / Videos / Music / Pictures", "Folder: All folders / <folders with
  favorites>"; OK steps through the values, left/right between them, up from the list), the
  list last opened first, each checked again with `library::file_entry` (gone or no longer
  allowed: not shown). Opening goes through the file's own folder like the search
  (`Browse::origin` = `Origin::Favorites`; back from that folder returns to the favorites,
  which are read again). Long press: the start options.
- **Slideshow (`slideshow` of each home screen, `src/slideshow.rs` pure + tested, admin:
  Home screen & media → Folders):** started with "Slideshow from here" or Play/Pause in the
  viewer. `interval_secs` 0 (default: next picture only by remote OK / → / click) or 2–600;
  `endless` (last → first and back); `shuffle` (chosen picture first, the rest shuffled,
  xorshift seeded by the time); `transition` none / fade (0.9 s cross-fade) / slide (0.7 s,
  the new picture pushes the old one out vertically, from below going forward);
  `ken_burns` (zoom 1 ↔ 1.15 and a pan per picture over interval + 2 × transition, 15 s by
  hand; pictures loaded 1.15 × bigger). The next picture is loaded ahead
  (`PictureView::ahead`). Play/Pause pauses a timed slideshow (ends one by hand), Stop ends
  it; at the end without `endless` it pauses. The caption shows 3 s after a key and while
  paused. A running timed slideshow keeps the screensaver away.
- **Read-only** (see above). Browsing is confined to the configured folder: paths are
  canonicalized and must stay inside it, so `..` and symlinks pointing outside are refused.
- Opening:
  - **Pictures:** built-in viewer (`src/pictures.rs`, `image` crate): decoded in a thread,
    turned upright (EXIF orientation), scaled to the screen; ←/→ previous/next, Esc back.
  - **Music:** built-in player screen (`src/audio.rs`). The sound comes from mpv without any
    window (`--no-video --force-window=no`), controlled over its IPC socket
    (`$XDG_RUNTIME_DIR/curator-audio.sock`): pause, previous/next, ±30 s; plays from the
    chosen track to the end of the folder. **Cover art** (`src/cover.rs`, read-only, in a
    thread): the picture embedded in the file (`lofty`; front cover first), else a cover file
    in the track's folder (`cover`, `folder`, `front`, `album`, `albumart`, `thumb`, exact
    name before prefix, e.g. `AlbumArt_{…}_Large.jpg`), else the folder's only picture.
    Files outside the configured folder (symlinks) are ignored.
  - **Videos:** the same mpv setup as the disc's main movie (`player::mpv_movie`): preferred
    audio/subtitle languages from the disc settings, resume tracking ("Resume from h:mm:ss" /
    "Play from beginning"; key `file-<FNV-1a of the path>`), nothing written next to the media.
- Config: `folders` in `config.json` (id, name, absolute path, `video`/`audio`/`images`). The
  admin interface has a folder picker (`GET /api/browse`, lists directories only, read-only).
  The removed `extensions` field is still accepted from older files but ignored.

### Websites (implemented, v1)

- The admin adds websites: name, start page (`https://…`, public domain name only: no IP
  address, `localhost`, `*.local`, user/password) and **"Allow all subdomains"** (default on).
- Rules (`src/sites.rs`, shared with the browser window, heavily tested):
  - **Pages (main frame):** with subdomains: the start host without a leading `www.` and all
    its subdomains (`www.kika.de` → `kika.de`, `*.kika.de`); without: exactly the start host.
    Hosts are compared after WHATWG URL normalization (lowercase, IDN → punycode, trailing dot
    removed), never as substrings (`kika.de.evil.com`, `evil.com/?kika.de`, `kika.de@evil.com`
    don't match).
  - **Media, scripts, styles, embedded players/frames:** from anywhere (websites use CDNs) …
  - … **except** local addresses and non-web schemes, blocked for every frame: `localhost`,
    `*.localhost`, `*.local`, loopback/private/link-local/CGNAT IPs (also IPv4-mapped IPv6),
    `file:` and other schemes. So a website can't reach the admin interface or devices at home.
- **Browser window `curator-web`** (`web/`, WebKitGTK via `wry` + `tao`): fullscreen,
  no address bar, only a round "‹" back button (top left, page history, dimmed without a
  previous page) and a ✕ close button (top right; both GTK overlays the page can't hide;
  hidden while the page itself is fullscreen, e.g. a video, via WebKit's enter/leave-fullscreen
  signals; theme hover effects switched off in the CSS). Holding **Esc**
  (or the remote's back key) for **3 s** closes it; short Esc presses still reach the page.
  **Every visited address is checked** (main frame, via WebKit's `load-changed`, which only
  concerns the main frame; on start, redirect and commit): a page outside the rules is
  stopped before it's committed and a dialog ("This page is not part of <name>", showing the
  blocked host) offers **"Go back"** (stay on the last allowed page; Enter) or **"Close
  website"**. Frames: wry's navigation handler (fires for all
  frames) only blocks local addresses. Pop-ups never open a new window: allowed ones load in
  the same window, others show the same dialog. **Downloads are blocked** (non-destructive). Cookies/cache live in
  `$XDG_CACHE_HOME/curator/web`.
- **Logos (`show_logo`, default on):** when the config is saved (and at admin start for
  missing ones), the admin interface (`admin/src/logos.ts`, Bun `fetch` + `HTMLRewriter`)
  reads the start page and picks the largest usable picture: icons ≥ 96 px (web app
  manifest, apple-touch-icon, `<link rel=icon sizes>`), then the preview image
  (`og:image`/`twitter:image`), then small icons, then `/favicon.ico`; no SVG. Only http(s)
  to public domain names (DNS answers in the home network are refused too), redirects
  checked per hop, 10 s / 4 MB limits, magic-byte check (PNG/JPEG/GIF/WebP/ICO/BMP). Stored
  as `$XDG_CACHE_HOME/curator/logos/<id>.img` + `<id>.json` (source), atomically;
  turned-off/removed ones are deleted. The media center never fetches anything: it checks
  the files' times every 5 s, decodes in a thread and draws the logo on a light plate
  (`WebsiteTile`); otherwise the globe. Admin: preview + "Look again"
  (`GET|POST /api/websites/:id/logo`, POST only for the saved website's URL).
- The media center starts it like a player (`--url`, `--allow` rules, `--title`,
  `--data-dir`), keeps it in front and can stop it (Esc on the "Playing…" screen). It looks
  for `curator-web` next to its own binary, then in `PATH`; if missing, website tiles are
  semi-transparent ("Not installed").
- Known limits: sub-resource requests (images, `fetch`) to local IPs aren't filtered (only
  navigations); a public domain that resolves to a local IP (DNS rebinding) isn't detected.
  The admin interface is still protected by its Host check and login.

### TV and radio (implemented, v1: German public broadcasters only)

- **List (`assets/broadcast/channels.json`, in the repo, built into the media center via
  `include_str!`, read by the admin from `../../assets`; `install.sh` copies
  `assets/broadcast` to `/opt/curator/assets`):** TV from the celluloidTV list
  (Axel-Erfurt's gist; dead ones dropped: WDR "weltweit", Lokalzeit Köln), radio from
  hirschharald/radiosender_streams_german without `privatsender.m3u` and without `rsa.m3u`
  (Radio Brocken, 89.0 RTL, SAW, Rockland are private too), plus MausRadio (WDR). Broken
  addresses there were replaced (Bayern 2 `br2/live`, SWR2 → SWR Kultur `liveradio.swr.de`,
  MDR Sachsen/JUMP were swapped: 284280 = Sachsen, 284320 = JUMP). Fields: id, name, group
  (admin list), url (https only), plate (`#RRGGBB` behind the logo: TV dark `#1D2433`, light
  for hr/MDR/phoenix; radio the station's color), logo_source.
- **Logos (`assets/broadcast/logos/{tv,radio}/<id>.png`, ≤ 320 px, in the repo):** TV from
  tv-logo/tv-logos (GitHub), radio from the ARD Audiothek image service (DLF too), Maus from
  wdrmaus.de. Embedded with `include_bytes!` (`broadcast::logos!`; a test checks list ↔ files).
- **Config:** `tv` / `radio` per home screen: ids, in the order shown; unknown ids are
  accepted and skipped (an update dropping a channel doesn't invalidate the config). Admin:
  Home screen & media → TV / Radio (grouped checkboxes with logos, `GET
  /api/broadcast/:kind/:id`; saved in the list's order).
- **TV (`PlayKind::Tv`):** mpv fullscreen like a movie (languages from the disc settings,
  `--ytdl=no`, `--idle=yes --force-window=yes`) with a generated script
  (`broadcast::tv_script` → `$XDG_CACHE_HOME/curator/player/curator-tv.lua`): up / down,
  next / previous, PgUp / PgDn, channel up / down switch through the chosen channels
  (around); media keys over IPC (`player::mpv_tv_key`, `script-message curator-tv-step`).
  A failing or ended stream keeps the window with "Can't be played right now" (checked:
  switching and a broken address). Statistics: `media-title` over IPC
  (`broadcast::watch_title`), category `tv`.
- **Radio (`Screen::Radio`):** windowless mpv (`player::radio_command`,
  `AudioPlayer::start_stream`), logo, name, now playing (`icy-title`) or "Live", left / right
  = other station, Enter = pause; usage like music (also under the screensaver); category
  `radio`.

### Allowed software and scripts (set up by the admin)

- **Emulators (`emulators` of each home screen, admin: Home screen & media → Emulators, row
  "Emulators", `src/emulator.rs`):** `system` dos (DOSBox) or snes (Snes9x core in RetroArch:
  the most used SNES emulator; RetroArch brings gamepad autoconfig and shaders); started
  and supervised as `PlayKind::Program`, always fullscreen, from a configuration we generate
  in `$XDG_CACHE_HOME/curator/emulators/`. DOS: up to 8 drive mappings (A–Y; Z: is DOSBox's
  own, `mount z` is refused), folder or image; type from the file (`classify`: ≤ 2.88 MB
  floppy, larger hard disk with `-size 512,63,16,<cyl>`; `.zip` unpacked into the private copy (`zip` crate; names outside and links skipped, at most 16 GB, counted while unpacking) and mounted as a folder, or as the image if it holds only one because `imgmount -t hdd` can't
  detect it, .iso/.cue CD); autostart, startup script, 4:3 correction. **DOSBox 0.74 ignores
  `mount -ro`**, so folders and floppy/hard disk images run from a private copy, made once in
  `$XDG_DATA_HOME/curator/emulators/dos/<id>/` (thread, `Screen::PreparingEmulator`), where the
  saves stay; the originals are never changed. SNES: ROM (only read), filter, aspect,
  whole-number scaling; saves in `…/emulators/snes/saves`; RetroArch's menu is switched off
  (it could open other files). `scripts/setup.sh` installs the packages and the pinned CRT
  filters and gamepad profiles into `/usr/local/share/curator/retroarch` (Ubuntu's RetroArch
  ships neither); without them a game runs unfiltered. Persistence: SNES `resume` (default on,
  RetroArch's automatic save state; battery saves are always kept, `autosave_interval` 30 s; only a real quit writes the state, a signal doesn't, so stopping sends `QUIT` on its stdin, `player::ask_to_stop`, with `quit_press_twice` off; it also needs `libretro_directory`, or it believes the core can't save states);
  DOS `keep_saves` (default on; off = fresh copy each start; DOSBox 0.74 has no save states).
  Game files live in curator's data folder (not the cache, which may be cleared): the
  admin panel uploads to `emulators/library/{dos,snes}/` (`admin/src/emulator-library.ts`,
  `POST /api/emulators/upload`, raw body, names sanitized, never overwrites, 1 GB kept free;
  unused uploads are removed a day later when saving), and a file chosen on the computer is
  copied at the first start (`.cue` stays in place: it names a data file beside it). Holding select + start on a gamepad
  for 1 s also closes programs and emulators (`CLOSE_COMBO_HOLD`). **Gamepad layouts for SNES
  (`src/pad_setup.rs`):** RetroArch takes the first profile with a perfect match (name + USB
  id), and its collection has several wrong ones for cheap pads (`USB Gamepad `, 0079:0011).
  `emulator::write_autoconfig` regenerates `…/snes/autoconfig/udev/` at each start without the
  stock files competing with ours, plus ours: learned on the TV (admin → Emulators → "Set up a
  gamepad on the TV", `POST /api/gamepad/calibrate`, control socket `calibrate_gamepad`,
  `Screen::PadSetup`, saved to `$XDG_DATA_HOME/curator/gamepads.json`) or built in
  (`pad_setup::builtin`). Profiles use RetroArch's button and axis numbers
  (`remote::PadIdentity`, mirrors `udev_joypad.c`).
- **Implemented (`programs` of each home screen, admin: Home screen & media → Programs, row
  "Programs"):** name, icon (one of ours, `ui::paint_program_icon`), command (absolute path
  or name in `PATH`), arguments (a list, one per line in the admin panel), optional start
  folder. Ids unique across home screens. **Tile pictures** (programs and emulators,
  optional `image`): uploaded in the admin panel (`POST /api/tile-image`, like wallpapers but
  JPEG/PNG/WebP only, ≤ 10 MiB, magic bytes; `<32 hex>.<ext>` in
  `$XDG_DATA_HOME/curator/images/`, never overwritten; preview `GET /api/tile-image/:file`;
  unused ones older than a day are removed on save, `pruneTileImages`). The media center
  loads them in a thread (`App::check_tile_images`, ≤ 512 px) and draws them whole above the
  name; missing or unreadable: the icon. `player::program_command`: no shell, own process
  group, parent-death signal. Runs as `Screen::Playing` (`PlayKind::Program`), so it gets
  the player's handling: window in front, usage time, stopped at the time limit,
  statistics (`program`), back to the menu when it exits. The remote's return or home
  button closes it at a single press (`RemoteMap::closes_program`, read from the device: the
  program's window keeps its keys; a keyboard's or normal mouse's aren't readable). Stopping
  signals the whole group, because a script's child is the real program
  (`player::signal_group`, `end_group`: SIGTERM, SIGKILL after 2 s, also for what a program
  left behind when it exited). A process that makes its own session escapes this.
- The admin can register specific programs or scripts as tiles (name, icon, command, arguments,
  working directory, allowed profiles).
- Only run what is registered. Launch with an explicit program + argument list, never via a
  shell string that includes user-supplied text, and never let the UI enter arbitrary commands.
- The media center supervises the child process: usage time counts toward limits, the process
  gets ended when time runs out or on a PIN-protected "stop", and the UI comes back to the
  front when it exits or crashes.

### Admin web interface (Bun + React)

- Responsive (`styles.css`): desktop = left menu; ≤ 1000 px narrower menu, tabs wrap;
  ≤ 760 px (phones) compact header (name + log out, status, the three pages as equal
  buttons), tabs as wrapping pills, full-width save button, 16 px inputs (no zoom on focus),
  bigger small buttons. Grid columns use `minmax(0, …)` so wide content never widens the
  page. Checked with headless Chrome screenshots at 375 / 768 / 1280 px.
- Layout: left menu with three pages, each with tabs (URL `#/page/tab`):
  **Home screen & media** (Home screen, Discs, Folders, Websites), **Parental control**
  (Status, Time limits), **Password & PIN** (PIN, Admin password). One "Save and apply" for all
  config tabs. Icons: Tabler via Iconify's offline data, extracted into `src/web/icons.ts` by
  `bun run icons` (no requests to iconify.design at runtime).

- Built with **Bun** (runtime, package manager, bundler, test runner) and **React**
  (TypeScript preferred).
- Manages profiles, PIN, time limits, allowed websites, registered apps/scripts, disc settings,
  and shows usage statistics.
- It writes the JSON config files into the media center user's config directory (see
  Configuration) and then **applies** them to the running Rust app. The Rust app reloads the
  config (file watching and/or an explicit reload signal or local IPC), or the admin
  interface restarts it when a reload isn't enough. Apply must not leave the screen black or
  show the desktop. If the app doesn't come back, show an error in the admin interface.
- The Rust app must check config files and handle invalid ones safely
  (keep the last valid config, log the error, report it to the admin interface).
- Security: the admin interface must require authentication. It is reachable from the home
  network by default (decided: parents use it from their phone or laptop); `--host 127.0.0.1`
  limits it to the computer itself. Never store the PIN or
  passwords in plaintext; store a slow hash (e.g. argon2) that both sides verify the same way.

#### Implemented (v1)

- **Server (`admin/src/app.ts`):** `Bun.serve` on `0.0.0.0:8787` by default. Port and address
  (`admin/src/settings.ts`, tested): command line `--port`/`--host` > env
  `CURATOR_ADMIN_PORT`/`CURATOR_ADMIN_HOST` > `<config dir>/admin-server.json`
  (`port`, `host`, `allowed_hosts`; unknown keys rejected) > defaults. Invalid values: exit with
  an error. pm2: `ecosystem.config.js` in the repo root (CommonJS; `admin/` is an ES module
  package), one fork instance (sessions are in memory).
  Serves the React app (`src/web/`, bundled by Bun via HTML import) and a JSON API:
  `GET /api/state`, `POST /api/setup|login|logout|password`, `GET|PUT /api/config`,
  `GET /api/status`.
- **Allowed host names (Password & PIN → Admin interface, `GET|PUT /api/admin-interface`):**
  `allowed_hosts` of `admin-server.json`, checked in the browser and on the server
  (`checkAllowedHosts`), active at once without a restart. localhost, IP addresses and this
  computer's name are always allowed. The name you are connected by can't be removed.
- **Security checks on every API call:** `Host` must carry our port and be an IP address,
  `localhost`, this computer's name (`<hostname>`, `<hostname>.local`) or an `allowed_hosts`
  entry; never another domain name (DNS rebinding); changing requests need `X-Curator: 1` and, if
  present, a same-origin `Origin` (CSRF); session cookie `HttpOnly; SameSite=Strict`, 8 h,
  in memory (a server restart logs everyone out); request bodies ≤ 64 KB.
- **Auth (`admin/src/auth.ts`):** first visit sets the admin password (≥ 8 characters), **only
  from the computer itself** (loopback client address; otherwise someone in the network could
  claim a fresh installation; `/api/state` returns `setupAllowed`),
  stored as argon2id PHC string in `admin.json` (created with `O_EXCL`, so setup can't be
  repeated). 5 wrong passwords within 15 min lock the login for 60 s.
- **Apply:** `PUT /api/config` validates, writes `config.json` atomically, then sends
  `{"command":"reload"}` to the media center's control socket (`src/control.rs`,
  `$XDG_RUNTIME_DIR/curator.sock`, mode 0600). If the media center isn't running, the
  config is still saved and applies at its next start.
- **Settings so far:** discs on/off, offer "Disc menu", preferred audio and subtitle languages
  (ISO 639-2/T codes; players also get the /B variant, e.g. `deu,ger`).
- Not yet: PIN, profiles, time limits, websites, apps, LAN access, `restart`, file-watch
  fallback, systemd user service.

## Repository layout

```
Cargo.toml        Rust media center (single crate for now; may become a workspace)
src/
  main.rs         entry point, window setup (`--windowed` for development)
  ui.rs           home screen / front row (egui): rows with focus navigation, disc chooser,
                  folder browser, overlays
  disc.rs         optical drive + disc detection (ioctl + udev)
  remote.rs       remote read from its input device, calibration (remote.json)
  long_press.rs   long press (OK held) for start options
  theme.rs        dark / light colors, frosted-glass boxes over the wallpaper
  wallpaper.rs    wallpaper decoding, cover-crop, blur (AVIF via mpv)
  tracks.rs       a video's audio/subtitle tracks (read with mpv), their labels
  recent.rs       recently played files per folder (recent.json)
  i18n.rs         interface languages (tr!, German table), also used by web/
  broadcast.rs    TV channels / radio stations: built-in list and logos, mpv TV script
  library.rs      read-only folder browsing (media filters, confinement to the folder)
  search.rs       search: name index per folder (background), matching
  sites.rs        website rules (allowed pages, always-blocked addresses); also used by web/
  pictures.rs     picture decoding for the built-in viewer (AVIF through mpv)
  slideshow.rs    slideshow order, timer, transitions, Ken Burns (pure)
  favorites.rs    starred files (favorites.json), filters
  airplay.rs      AirPlay receiver: UxPlay process, its log (connections, mirroring)
  audio.rs        built-in music player (windowless mpv controlled over IPC)
  volume.rs       system volume for the remote's volume buttons (wpctl / pactl)
  screensaver.rs  screensaver timing, title motion/colors, aerial files
  pong.rs         the Ping Pong game (rules, computer player, menus, drawing)
  bricks.rs       Brick Breaker (rules, stages, drawing)
  dodger.rs       Star Dodger (rules, starfield, pixel drawing)
  power.rs        power button: press / hold 3 s (log out) / hold 8 s (shut down); logind
  gamepad.rs      gamepad state and menu navigation (events from remote.rs)
  inhibit.rs      keeps the computer from blanking the screen (D-Bus inhibit)
  blocks.rs       Block Stacker (rules, 2 players, drawing)
  highscores.rs   the games' high score lists and name entry
  x11.rs          own Xwayland + tiny window manager for registered programs in the kiosk
  stats.rs        usage statistics (what was used when; day files, pruning)
  sound.rs        game sounds (generated WAV files, played with pw-play / paplay / aplay)
  music.rs        game music: MIDI reader, chip-style synth, looping with mpv
  emulator.rs     DOSBox and RetroArch: generated configs, DOS private copies
  pad_setup.rs    SNES gamepad layouts: built-in and learned profiles, the setup's logic
  makemkv.rs      makemkvcon robot-output parser, main title selection
  player.rs       builds the player commands (mpv / VLC with libmmbd)
  resume.rs       resume positions via mpv IPC
  store.rs        JSON files in XDG dirs (disc cache, resume), atomic writes
assets/
  music/          the games' tunes (MIDI)
  broadcast/      TV / radio list (channels.json) and logos
scripts/
  setup.sh        installs players, builds MakeMKV from source (--no-makemkv: packages only)
  install.sh      kiosk install for the current account (cage session, admin service)
  uninstall.sh    undoes install.sh (--purge: also settings and data)
  remote-access.sh  udev rule: read access to the remote only (for src/remote.rs)
  firewall.sh     ufw rules for the admin panel and AirPlay (local or any network)
  config.rs       config.json: types, validation, load/reload (fail closed)
  control.rs      control socket for the admin interface (reload/status)
web/              curator-web: locked-down fullscreen browser window (WebKitGTK via wry),
                  workspace member; includes src/sites.rs via #[path]
ecosystem.config.js  pm2 config for the admin panel (CommonJS, so it lives outside admin/)
admin/            Bun + React admin web interface
  src/server.ts   entry point
  src/app.ts      HTTP server, API routes, security checks
  src/auth.ts     admin password (argon2id), sessions, login rate limit
  src/config.ts   config types + validation (mirror of src/config.rs)
  src/emulator-library.ts  uploaded disk images and ROMs
  src/channels.ts the TV / radio list (assets/broadcast/channels.json); broadcast.ts: logos
  src/settings.ts port / listen address / allowed Host names (args, env, admin-server.json)
  src/control.ts  control socket client
  src/wallpapers.ts  uploaded wallpapers: type check, storing, serving, cleanup
  src/aerial.ts   screensaver videos: list, sizes, downloads (apple-root-ca.pem pinned)
  src/processes.ts  running media centers of this user (warning about stray ones)
  src/files.ts    XDG paths, atomic JSON writes
  src/web/        React app (index.html, main.tsx, styles.css)
  test/           bun tests (config validation, API incl. security checks)
docs/
  config.schema.json   config format (contract between both parts)
  config.example.json  example, validated by tests on both sides
```

## Development commands

Rust media center:

```sh
cargo build                                  # debug build
cargo build --release                        # release build
cargo run                                    # run the media center (fullscreen)
cargo run -- --windowed                      # run in a window (development)
cargo test                                   # run all tests
cargo test <name>                            # run tests matching a name
cargo fmt                                    # format code
cargo clippy --all-targets -- -D warnings    # lint (treat warnings as errors)
cargo build -p curator-web              # website window (needs libwebkit2gtk-4.1-dev, libdbus-1-dev)
cargo clippy --workspace --all-targets -- -D warnings   # lint both, once the WebKit dev files exist
```

`cargo build` alone builds only the media center, so it works without the WebKit dev files.

System setup (players, MakeMKV built from source into `/usr/local`; needs sudo, asks to accept
the MakeMKV license):

```sh
scripts/setup.sh
```

Development keys: arrows to move, Enter/Space to select, Esc/Backspace to go back,
Ctrl+Q to quit (asks first, like the power button; with a PIN set, asks for the PIN).

Admin web interface (from `admin/`):

```sh
bun install          # install dependencies
bun run dev          # start the server with hot reload → http://127.0.0.1:8686/ (8787 stays free for the installed service)
bun run start        # start in production mode
bun run typecheck    # tsc --noEmit
bun test             # run tests
```

For experiments without touching the real config, run both parts with
`CURATOR_CONFIG_DIR=/some/tmp/dir` (and `CURATOR_ADMIN_PORT` for a second server).

Before you consider a change done, run the formatter, linter and tests for every part you touched.

## Code conventions

### Rust

- Use stable Rust (2021 edition or newer) and idiomatic code. Keep it formatted with `rustfmt`
  and free of clippy warnings.
- Error handling: return `Result` instead of calling `unwrap()`/`expect()` in non-test code,
  unless the invariant really cannot fail (and then say why in the `expect` message).
- Keep the policy logic (profiles, PIN, time limits, domain matching, allowed apps) separate from
  the UI and from OS integration, so it can be tested without a display.
- Put unit tests next to the code in `#[cfg(test)] mod tests` and integration tests in `tests/`.

### Bun / React

- TypeScript, function components and hooks. Use Bun's built-in tools (`bun test`, the Bun bundler)
  before adding other tooling.
- Validate all input on the server side before writing config files. Write files atomically
  (write a temp file, then rename) so the media center never reads a half-written file.

### General

- Security- and child-safety-relevant code (PIN checks, domain matching, time limits, launcher)
  must have tests, including tests for ways around it.
- Fail closed: if config is missing or invalid, or a check errors, deny access instead of allowing it.
- Non-destructive: never write outside curator's own folders (see "Non-destructive:
  read-only media access"). Review every new file operation against this.
- No telemetry and no unneeded network calls. Usage data and config stay on the machine.
  (The only fetches besides the websites themselves and the TV / radio streams the
  media center plays, all by the admin interface: the website
  logos from the configured websites when saving, and for the aerial screensaver the video
  list from GitHub (AerialWindows/Aerial) and the chosen videos from Apple's server.)
- Follow the XDG Base Directory spec for config, data and cache locations.
- Stay desktop-environment agnostic (see Deployment target).
- Add dependencies sparingly and prefer well-maintained crates and packages. Explain why a new
  dependency is needed when adding it.
- Keep user-facing strings out of deep logic so localization is possible later.

## Planned architecture

### Admin interface: user, permissions, authentication

- **v1:** the Bun admin server runs as a **systemd user service of the media center user**. It
  owns `$XDG_CONFIG_HOME/curator/` and needs no extra permissions. It listens on all
  interfaces by default, so parents reach it from their own account or from other devices.
- **Known weakness:** every process of the media center user can write the config, including
  registered apps and scripts. Registered apps must therefore not give file access (no file
  managers, terminals, "save as" dialogs with free paths). Document this in the admin interface
  where apps are registered.
- **Later hardening:** the admin server runs as a separate system user and the config moves to
  `/etc/curator/` (writable by the admin user, read-only for the media center user). To make
  this switch easy, the Rust app reads `$XDG_CONFIG_HOME/curator/` by default but accepts an
  override path (command-line flag / environment variable).
- **Authentication:** on first start, the admin interface asks to set an admin password.
  Passwords and the PIN are hashed with argon2 via `Bun.password.hash()`. The result is a
  standard PHC string that the Rust app verifies with the `argon2` crate, so both sides check
  the same stored hash. Use cookie sessions (`HttpOnly`, `SameSite=Strict`) with CSRF
  protection. Plain HTTP in the home network (passwords readable on the network; see open decisions).

### Applying config changes (reload / restart)

- The Rust app opens a **Unix socket at `$XDG_RUNTIME_DIR/curator.sock`** with the commands
  `reload`, `restart` and `status`. Replies are structured (JSON), e.g. "ok" or the exact
  validation error, so the admin interface can show the result immediately.
- **Reload is the normal case:** load the new config, validate it, swap it in live. If it's
  invalid, keep the old config and return the error.
- **File watching** (`notify` crate, debounced) is a fallback, for example for hand-edited JSON.
- **Restart (implemented):** admin panel → Home screen → "Restart media center"
  (`POST /api/restart` → control socket `restart`): players/music/screensaver are stopped,
  usage saved, then the app `exec`s `argv[0]` (the kiosk starts it by its installed path).
  Not `/proc/self/exe`: after `install.sh --update` that names the deleted old file in its
  old folder (`/opt/curator.old/… (deleted)`), so the restart failed with ENOENT. If
  `exec` fails under the kiosk loop, the app exits 1 and the loop starts it again. No dependency on systemd's graphical-session support, which
  isn't equally reliable on every desktop. Only needed for changes that can't be applied live
  (e.g. switching the playback backend).
- **Crash recovery:** a small supervisor mode (`curator --supervise`, started at login)
  restarts the app if it exits unexpectedly. Back off if it keeps crashing, and show an error
  screen instead of the desktop.

### Dedicated media center account and session

- **Default: kiosk session.** A minimal Wayland kiosk compositor (e.g. **cage**) runs only
  curator. It's installed as its own session entry (`/usr/share/wayland-sessions/`), next
  to GNOME, KDE, Cinnamon, …, and the display manager logs the media center user into it
  automatically. This is desktop-environment independent and has no desktop to escape to (no
  panels, Super key, Alt+Tab, notifications). Registered apps and the browser show fullscreen
  on top. When they close, the media center is back.
- **Fallback: desktop autostart.** A normal desktop session that starts the app via an XDG
  autostart `.desktop` file. Easier, but each desktop's shortcuts can reach the desktop, so it's
  only for testing or younger children, not the locked-down mode.
- **Account hardening:** normal user without admin rights (not in `sudo`/`wheel`), strong
  password even with autologin. Ctrl+Alt+F1–F6 lead to the other text consoles, which ask for a
  password.
- **Leaving the media center (implemented):** power button left of the padlock (top right;
  "up" from the top row, left/right between the two) or Ctrl+Q. `src/power.rs`
  (`PowerHold`, tested): released before 3 s → "Exit the media center?" (Standby / Exit / Shut
  down the computer / Cancel, Cancel preselected; Standby = logind `Suspend`, no PIN needed); released after 3 s → log out; held 8 s → shut
  down. While held (OK keys, the remote's device-only OK, or the mouse on it): a ring fills
  around the button, from 3 s a hint ("Release now: log out" / "Keep holding: … shut down")
  with a progress bar. With a PIN set, log out and shut down ask for it first
  (`LockView::for_exit(shutdown)`, same wrong-PIN waiting; back with nothing entered
  cancels). Exit: players/music stopped, usage saved, window closed (exit 0: the kiosk
  session ends). Shut down: logind `PowerOff(false)` over D-Bus (polkit allows it for the
  active session; not while other users are logged in, then a message is shown). Before: with the PIN, it logs out to the login screen, where parents log
  into their own account.
- **Power off setting (`power.enabled`, default true, shared; admin: Home screen & media →
  Power off; off when the config is invalid):** off = no power button, Ctrl+Q and the
  remote's power key do nothing, only the computer's own button is left. logind shuts down
  by itself on `KEY_POWER` of every device tagged `power-switch` (udev tags all devices with
  keys), and an inhibitor (`handle-power-key`) would also block the computer's own button,
  which must keep working. So `scripts/remote-access.sh` (and `install.sh` for remotes set up
  earlier) writes `/etc/udev/rules.d/71-curator-remote-power.rules` (`TAG-="power-switch"`
  by USB id; must sort after `70-power-switch.rules`), and the media center reads
  `KEY_POWER` from the device: allowed = shut down (with a PIN, after it; not on the lock
  screen or during calibration). The admin tab warns while that rule is missing
  (`remotePowerFree` in `/api/status`).
- **Firewall (`scripts/firewall.sh`, ufw only):** `open airplay` (the AirPlay ports plus
  mDNS UDP 5353), `open admin [PORT]` (the admin panel, default 8787), each with
  `--local` or `--any` (required); `close [airplay|admin|all]`, `networks`, `active`,
  `missing <kind>`. `--local`: the networks the computer is in now, from the kernel's
  routes (`ip -4 route show scope link`, `ip -6 route show proto kernel`) of real
  interfaces only (`/sys/class/net/<if>/device`, or the default route's; not container /
  VM bridges, not link-down), IPv6 link-local as fe80::/10; a snapshot, so run `open`
  again after moving to another network. `--any`: any source address, IPv4 and IPv6 (ufw
  adds the v6 twin), for computers behind a home router. Rules carry the comments
  "curator AirPlay" / "curator admin panel", and close deletes exactly those (by number,
  highest first); open replaces them. `install.sh` asks once who may connect (1 = local
  network, the default; 2 = any) and then for each port (only while ufw is active and the
  rules are missing; admin not when `admin-server.json` sets a loopback host; the port is
  read from it): `--yes` opens for the local network; no terminal / no shows the commands
  at the end; `--update` asks nothing and only shows them. `uninstall.sh` runs `close all`.
- **Installer / setup script:** autologin works differently per display manager (GDM, SDDM,
  LightDM). Handle that in a setup script that supports all three, not in the app, so the app
  itself stays desktop-agnostic.
- **Implemented (example, `scripts/install.sh` / `scripts/uninstall.sh`, apt + systemd):** for
  the current account or `--user NAME` (run from an admin account; per-user steps via
  `sudo -u` / `systemctl --user --machine=NAME@`). It builds and installs to `/opt/curator` (root-owned, own copy of
  `bun`), and adds `/usr/share/wayland-sessions/curator.desktop`, which runs
  `bin/curator-session`: `cage -s` (VT switching stays) plus the system keyboard layout
  from `/etc/default/keyboard`, logging via `systemd-cat -t curator`. Inside cage,
  `bin/curator-kiosk` restarts the media center after crashes (exit 0 = Ctrl+Q ends the
  session; 5 quick crashes end it too) and stops once its cage is gone (`kill -0 $PPID`):
  an orphaned loop once started a second media center into the next session, hidden from
  the admin panel. Also, only one media center runs per user (`flock` on
  `$XDG_RUNTIME_DIR/curator.lock`, `store::lock_instance`; released on exit/exec); a
  second one exits with 0. And a media center started by a `curator-kiosk` loop whose
  parent is init or a `systemd` manager (the loop outlived its session; logout doesn't end
  user processes on Ubuntu) exits at once (`store::started_by_orphaned_kiosk`), also with
  loops from older installs. The admin panel warns when more media centers of the user run than
  the one on the control socket (`status` reports its `pid`; `admin/src/processes.ts` reads
  `/proc`: comm exactly `curator`, same uid) and offers "End the extra one"
  (`POST /api/instances/stop-extra`, SIGTERM, only while one is connected), plus the
  `sudo kill <pids>` command for a terminal. The default session is set via AccountsService
  (`SetSession`/`SetXSession`/`SetSessionType`, read by GDM and LightDM). The admin panel is a
  systemd user service (`curator-admin.service`) with lingering. `install-state`
  (KEY=VALUE, read as data, never sourced) keeps the previous session and linger state for
  the uninstaller. No autologin changes (system settings do that).
- **No X11 in the kiosk:** cage 0.1.5 (Ubuntu 24.04) segfaults in `wl_list_remove` as soon as
  any X11 client closes (even `xeyes`), which ends the session. So `curator-kiosk` unsets
  `DISPLAY` and the media center, mpv, VLC, DOSBox, RetroArch and the website window use
  Wayland. **Registered programs** get an X server of their own (`src/x11.rs`, needed by
  X11-only games, e.g. Godot 3): in a Wayland session without `DISPLAY`,
  `player::program_command` starts `curator --x11-session <W>x<H> -- <command> <args>`
  (process renamed `curator-x11`, so the admin panel doesn't count it as a media center):
  a rootful `Xwayland -fullscreen -geometry <screen>` (only one Wayland window to cage, so
  its X11 crash isn't hit; checked headless), cookie in `$XDG_RUNTIME_DIR/curator-x11-<pid>.auth`
  (0600, `XAUTHORITY`), a minimal window manager in that process (x11rb: every window fills
  the screen and gets the focus, dialogs centered, EWMH fullscreen announced), then the
  program with `DISPLAY` set; server and cookie go when it exits. VLC's window is Qt's
  (`qtwayland5`, installed by `install.sh`, also on `--update`; its own Wayland window plugin
  doesn't start under cage) and it runs without hardware decoding (`--avcodec-hw=none
  --glconv=none`: the probe crashed in libva-wayland). Reproduce without a screen: `WLR_BACKENDS=headless WLR_RENDERER=pixman
  WLR_LIBINPUT_NO_DEVICES=1 cage -s -- …`.
- **Covered window (`App::logic`, `while_covered`):** under Wayland the compositor sends no
  frames to a window that a player or game covers, so `ui` doesn't run. eframe calls
  `App::logic` instead (after `MISSED_REDRAW_TIMEOUT`, 250 ms). Everything that must go on while
  something is in front has to be reachable from `while_covered`: child exit, usage and time
  limits (`poll_background`), closing buttons, control socket requests, device volume.
- **Kiosk escapes closed so far:** mpv's console (`` ` `` / `:`, its `run` command starts
  programs) is unbound in `MPV_INPUT_CONF`. Open: VLC's Qt menus and WebKit file-upload
  dialogs (file browsing, nothing can be started).

## Decisions made

- **Name:** the project was called "familynovice" until 2026-11-08 and is now **curator**
  (binaries `curator`, `curator-web`, `curator-kiosk`; folders `…/curator`; env
  `CURATOR_*`; D-Bus `org.mpris.MediaPlayer2.curator`; header `X-Curator`). Old folders are
  taken over on first start (`store::migrate_old_folders` / `files.ts migrateOldFolders`);
  `scripts/install.sh` takes over an installation under the old name (`/opt/familynovice`,
  its session, admin service and remote udev rule). The only places the old name may appear.

- **UI toolkit:** `egui` via `eframe` (wgpu renderer; runs on Wayland and X11). The home screen
  is painted by hand (`Painter`) for a 10-foot look, scaled relative to a 1080p layout.
- **Disc playback:** separate fullscreen player processes. mpv plays the main movie, VLC plays
  with disc menus. Decryption comes from MakeMKV's `libmmbd`. The media center waits for the
  player to exit and then shows the home screen again.
- **System packages (apt):** see `APT_PACKAGES` in `scripts/setup.sh`.
- **Website engine:** WebKitGTK via `wry`/`tao` in a separate process (`web/`), so the media
  center itself doesn't depend on GTK/WebKit. Blocking: see "Websites".
- **Admin ↔ media center:** JSON lines over a Unix socket (`src/control.rs`); config as one
  `config.json`, validated on both sides.

## Open decisions

Record each choice here once it is made:

- whether to offer HTTPS for the admin interface (reachable from the network by default)
- when to move to the hardened config setup (see "Admin interface: user, permissions, authentication")
- support for non-apt distributions in `scripts/setup.sh`
