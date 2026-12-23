//! AirPlay receiver: UxPlay (apt package `uxplay`, GPL, a separate process like the
//! players) mirrors the screen of an iPhone, iPad or Mac, or plays its sound.
//!
//! Switched on and off with the AirPlay button on the home screen (off at every start).
//! While it is on and nothing else is in the way (lock screen, a player, website or
//! program in front), UxPlay runs and announces the media center by its home screen
//! title (mDNS through avahi-daemon). A client's mirrored screen opens as UxPlay's own
//! fullscreen window; the media center keeps it in front, counts the time towards the
//! limits and stops UxPlay at the time limit or a lock.
//!
//! Connections are followed through UxPlay's log on stdout (debug level: only there does it
//! say "Open connections: N" when one ends), line-buffered with `stdbuf -oL` (stdout to a
//! pipe is block-buffered otherwise). UxPlay's own startup file (`~/.uxplayrc`) is not read:
//! `UXPLAYRC` points to an empty file in our cache. Nothing is written next to any media;
//! UxPlay keeps no key or register files with these options.
//!
//! Audio-only streams (music from an iPhone) bring the song's title, artist and album:
//! UxPlay prints them after a "====Audio Metadata====" line ("Title: …", "Artist: …",
//! "Album: …"), and writes the cover art to a file in our cache (`-ca`), logging
//! "coverart size N written to …" once it is complete. The media center shows them as a
//! card (`ui::App::airplay_card`).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::pictures::Picture;
use std::time::{Duration, Instant};

/// After a crash, wait this long before starting UxPlay again (it may be port trouble).
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Longest accepted network name (mDNS labels are at most 63 bytes).
const MAX_NAME_BYTES: usize = 60;
/// Longest kept title / artist / album (characters).
const MAX_FIELD_CHARS: usize = 200;
/// The cover is shrunk to this many pixels (each side).
const COVER_PIXELS: u32 = 640;

/// The decoded cover and the `State::cover_serial` it was read for.
type SharedCover = Option<(u64, Arc<Picture>)>;

/// The song an audio-only client plays (from its metadata).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

impl Track {
    /// Anything worth showing.
    pub fn known(&self) -> bool {
        self.title.is_some() || self.artist.is_some()
    }
}

/// What UxPlay told us about its clients.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// Open connections (an iPhone keeps one while mirroring or playing).
    pub connections: u32,
    /// A mirrored screen is shown (UxPlay's video window is open).
    pub mirroring: bool,
    /// The device that asked to connect last ("Anna's iPhone").
    pub client: Option<String>,
    /// UxPlay said it can't run (e.g. ports in use, no avahi-daemon).
    pub problem: Option<String>,
    /// The song of an audio-only stream (from its metadata), until the client disconnects.
    pub track: Option<Track>,
    /// Counts metadata blocks (a new song or new details).
    pub track_serial: u64,
    /// Counts the cover files UxPlay wrote.
    pub cover_serial: u64,
    /// After a metadata header: "Title: …" lines are the song's.
    in_metadata: bool,
    /// UxPlay runs but can't work (its ports are taken): stop it and try again later.
    broken: bool,
}

impl State {
    /// Follow one line of UxPlay's output.
    pub fn read_line(&mut self, line: &str) {
        let line = line.trim();
        if line.starts_with('=') && line.contains("Audio Metadata") {
            self.track = Some(Track::default());
            self.track_serial += 1;
            self.in_metadata = true;
            return;
        }
        if self.in_metadata {
            let field = |value: &str| {
                let value: String = value
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_FIELD_CHARS)
                    .collect();
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_owned())
            };
            let track = self.track.get_or_insert_with(Track::default);
            // "Album artist: …", "Sort Album: …" and the like are skipped.
            if let Some(v) = line.strip_prefix("Title: ") {
                track.title = field(v);
                return;
            } else if let Some(v) = line.strip_prefix("Artist: ") {
                track.artist = field(v);
                return;
            } else if let Some(v) = line.strip_prefix("Album: ") {
                track.album = field(v);
                return;
            }
        }
        if line.contains("coverart size") && line.contains("written to") {
            self.cover_serial += 1;
            return;
        }
        if let Some(n) = line.strip_prefix("Open connections:") {
            if let Ok(n) = n.trim().parse() {
                self.connections = n;
                if n == 0 {
                    self.client = None;
                    self.mirroring = false;
                    self.track = None;
                    self.in_metadata = false;
                }
            }
        } else if let Some(rest) = line.strip_prefix("connection request from ") {
            // "connection request from Anna's iPhone (iPhone14,2) with deviceID = …"
            let name = rest
                .rsplit_once(" with deviceID")
                .map_or(rest, |(name, _)| name);
            let name = name.rsplit_once(" (").map_or(name, |(name, _)| name);
            let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
            if !name.is_empty() {
                self.client = Some(name);
            }
        } else if line.contains("Begin streaming to GStreamer video pipeline") {
            self.mirroring = true;
        } else if line.contains("raop_rtp_mirror tcp socket is closed")
            || line.contains("raop_rtp_mirror->running is no longer true")
        {
            self.mirroring = false;
        } else if line.contains("Is another instance of")
            || line.contains("Error initialising socket")
        {
            // Its ports are in use (e.g. by a UxPlay left over): it never receives anything.
            self.problem = Some(line.chars().take(200).collect());
            self.broken = true;
        } else if line.contains("dnssd") && line.contains("ERROR") {
            self.problem = Some(line.chars().take(200).collect());
        }
    }

    pub fn connected(&self) -> bool {
        self.connections > 0
    }

    /// The song playing over AirPlay (audio only, not while mirroring), if it is known.
    pub fn playing(&self) -> Option<&Track> {
        self.track
            .as_ref()
            .filter(|t| t.known() && self.connected() && !self.mirroring)
    }
}

/// A line worth keeping in our log although it changes nothing (UxPlay's errors).
fn worth_logging(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("error") || lower.contains("failed") || lower.contains("could not")
}

/// Is UxPlay installed (in `PATH`)?
pub fn installed() -> bool {
    find("uxplay").is_some()
}

fn find(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
}

/// The network name: the home screen's title, cleaned for mDNS and Apple's devices:
/// letters (also ä, é, …), digits, spaces and plain punctuation only. Emoji and other
/// symbols go ("Medienzeit 🚀" → "Medienzeit"): suspected when Apple Music on a Mac connected
/// but never sent any sound. Runs of spaces become one.
pub fn network_name(title: &str) -> String {
    let kept: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "&'-_()+,!?".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    while name.len() > MAX_NAME_BYTES {
        name.pop();
    }
    let name = name.trim().to_string();
    if name.is_empty() {
        "curator".into()
    } else {
        name
    }
}

/// The UxPlay command (`wayland`: a Wayland session without X11, as in the kiosk;
/// `cover_file`: where UxPlay writes a song's cover art, in our cache).
pub fn command(name: &str, rc_file: &Path, cover_file: &Path, wayland: bool) -> Command {
    let mut cmd = if find("stdbuf").is_some() {
        let mut c = Command::new("stdbuf");
        c.arg("-oL").arg("uxplay");
        c
    } else {
        Command::new("uxplay")
    };
    // `-p`: the fixed ports (TCP 7000, 7001, 7100; UDP 6000, 6001, 7011), which
    // `scripts/firewall.sh open airplay` opens in ufw; without it UxPlay picks random ones.
    // `-vsync no`: show each mirrored frame when it arrives (UxPlay's advice for a Mac's
    // screen); with the client's timestamps, frames can all count as late and none shows.
    cmd.arg("-n")
        .arg(name)
        .arg("-nh")
        .arg("-d")
        .arg("-vsync")
        .arg("no")
        .arg("-p")
        .arg("-ca")
        .arg(cover_file);
    if wayland {
        // autovideosink may pick a sink that needs X11. No `-fs`: it sets waylandsink's
        // `fullscreen`, which fails under cage ("Window has no size set", reproduced
        // headless), ending the client's session at once, sound included (a Mac's Apple
        // Music starts a video session too). cage shows every window fullscreen anyway.
        cmd.arg("-vs").arg("waylandsink");
    } else {
        cmd.arg("-fs");
    }
    cmd.env("UXPLAYRC", rc_file)
        // The same sound role as our players (`player::MPV_PIPEWIRE_PROPS`).
        .env("PIPEWIRE_PROPS", crate::player::MPV_PIPEWIRE_PROPS)
        .env("PULSE_PROP", "media.role=music")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::player::supervise(&mut cmd);
    cmd
}

/// The running receiver (or the wish to run it).
pub struct AirPlay {
    child: Option<Child>,
    /// The name it announces (restarted when the title changes).
    name: String,
    pub state: Arc<Mutex<State>>,
    /// The song's cover (decoded from UxPlay's file) and the `cover_serial` it belongs to.
    cover: Arc<Mutex<SharedCover>>,
    /// The last crash (no restart before `RETRY_AFTER`).
    failed_at: Option<Instant>,
}

impl Default for AirPlay {
    fn default() -> Self {
        Self {
            child: None,
            name: String::new(),
            state: Arc::new(Mutex::new(State::default())),
            cover: Arc::new(Mutex::new(None)),
            failed_at: None,
        }
    }
}

impl AirPlay {
    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The cover of the song playing (with a number that changes with the picture).
    pub fn cover(&self) -> Option<(u64, Arc<Picture>)> {
        self.cover.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    /// A client mirrors or plays right now.
    pub fn connected(&self) -> bool {
        self.running() && self.state().connected()
    }

    /// Run UxPlay (`want`) or not, announcing `name`. Call it often (also while covered):
    /// it notices a crash and restarts after a while.
    pub fn ensure(&mut self, want: bool, name: &str, repaint: impl Fn() + Send + 'static) {
        if let Some(child) = &mut self.child
            && let Ok(Some(status)) = child.try_wait()
        {
            log::warn!("AirPlay (uxplay) ended: {status}");
            self.child = None;
            self.failed_at = Some(Instant::now());
            self.reset_state();
            self.state.lock().unwrap_or_else(|p| p.into_inner()).problem =
                Some(format!("uxplay ended: {status}"));
        }
        if self.child.is_some() && self.state().broken {
            log::warn!("AirPlay (uxplay) can't open its ports: trying again in 30 s");
            let problem = self.state().problem;
            self.stop();
            self.failed_at = Some(Instant::now());
            self.state.lock().unwrap_or_else(|p| p.into_inner()).problem = problem;
        }
        if self.child.is_some() && (!want || self.name != name) {
            self.stop();
        }
        if want && self.child.is_none() && self.failed_at.is_none_or(|t| t.elapsed() > RETRY_AFTER)
        {
            self.start(name, repaint);
        }
        if !want {
            self.failed_at = None;
            self.state.lock().unwrap_or_else(|p| p.into_inner()).problem = None;
        }
    }

    fn start(&mut self, name: &str, repaint: impl Fn() + Send + 'static) {
        let Some(cache) = crate::store::airplay_cache_dir() else {
            log::warn!("AirPlay: no cache directory");
            return;
        };
        let rc = cache.join("uxplayrc");
        if let Err(e) = std::fs::create_dir_all(&cache).and_then(|()| std::fs::write(&rc, b"")) {
            log::warn!("AirPlay: cannot write {}: {e}", rc.display());
            return;
        }
        let cover_file = cache.join("cover");
        // An old song's cover must not show up for the next one.
        let _ = std::fs::remove_file(&cover_file);
        let wayland =
            std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_some();
        let mut cmd = command(name, &rc, &cover_file, wayland);
        log::info!("AirPlay on: {cmd:?}");
        self.reset_state();
        self.state.lock().unwrap_or_else(|p| p.into_inner()).problem = None;
        match cmd.spawn() {
            Ok(mut child) => {
                if let Some(out) = child.stdout.take() {
                    let state = Arc::clone(&self.state);
                    let cover = Arc::clone(&self.cover);
                    std::thread::spawn(move || {
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            let (changed, now) = {
                                let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
                                let before = s.clone();
                                s.read_line(&line);
                                (*s != before, s.clone())
                            };
                            // Songs aren't written to the log.
                            let song = ["Title: ", "Artist: ", "Album: "]
                                .iter()
                                .any(|f| line.trim_start().starts_with(f));
                            if changed && !song {
                                log::info!("AirPlay: {}", line.trim());
                            } else if worth_logging(&line) {
                                log::warn!("AirPlay (uxplay): {}", line.trim());
                            }
                            follow_cover(&cover, &now, &cover_file);
                            if changed {
                                repaint();
                            }
                        }
                    });
                }
                self.child = Some(child);
                self.name = name.to_owned();
            }
            Err(e) => {
                log::warn!("AirPlay: cannot start uxplay: {e}");
                self.failed_at = Some(Instant::now());
                self.state.lock().unwrap_or_else(|p| p.into_inner()).problem =
                    Some(format!("cannot start uxplay: {e}"));
            }
        }
    }

    fn reset_state(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.connections = 0;
        s.client = None;
        s.mirroring = false;
        s.track = None;
        s.in_metadata = false;
        s.broken = false;
        drop(s);
        *self.cover.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Stop UxPlay (SIGTERM to its group, SIGKILL after 2 s, in a thread).
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        log::info!("AirPlay off");
        self.reset_state();
        let pid = child.id();
        std::thread::spawn(move || {
            crate::player::end_group(pid);
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

/// Read UxPlay's cover file when it wrote a new one; forget the cover when the song is gone.
/// UxPlay writes the file first and logs after it closed it, so it is complete here.
fn follow_cover(cover: &Mutex<SharedCover>, state: &State, file: &Path) {
    let current = cover
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|(n, _)| *n);
    if state.track.is_none() {
        if current.is_some() {
            *cover.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
        return;
    }
    if state.cover_serial == 0 || current == Some(state.cover_serial) {
        return;
    }
    let picture = std::fs::read(file)
        .map_err(|e| e.to_string())
        .and_then(|bytes| crate::pictures::load_bytes(&bytes, COVER_PIXELS, COVER_PIXELS));
    let picture = match picture {
        // UxPlay's placeholder is a single white pixel.
        Ok(p) if p.width > 1 && p.height > 1 => Some((state.cover_serial, Arc::new(p))),
        Ok(_) => None,
        Err(e) => {
            log::debug!("AirPlay cover: {e}");
            None
        }
    };
    *cover.lock().unwrap_or_else(|p| p.into_inner()) = picture;
}

impl AirPlay {
    /// Stop UxPlay and wait until it is gone (before a restart or exit: a UxPlay left
    /// running keeps the ports, and the next one can't open them). At most ~2 s.
    pub fn stop_now(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        log::info!("AirPlay off (waiting for uxplay)");
        self.reset_state();
        let pid = child.id();
        crate::player::signal_group(pid, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
        crate::player::signal_group(pid, libc::SIGKILL);
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for AirPlay {
    fn drop(&mut self) {
        if let Some(child) = &self.child {
            crate::player::signal_group(child.id(), libc::SIGTERM);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_connections_in_the_log() {
        let mut s = State::default();
        s.read_line("UxPlay 1.68: An Open-Source AirPlay mirroring and audio-streaming server.");
        assert!(!s.connected());
        s.read_line(
            "connection request from Anna's iPhone (iPhone14,2) with deviceID = 12:34:56:78:9A:BC",
        );
        assert_eq!(s.client.as_deref(), Some("Anna's iPhone"));
        s.read_line("Open connections: 1");
        assert!(s.connected());
        s.read_line("Begin streaming to GStreamer video pipeline");
        assert!(s.mirroring);
        s.read_line("*** ERROR: raop_rtp_mirror tcp socket is closed");
        assert!(!s.mirroring);
        s.read_line("Begin streaming to GStreamer video pipeline");
        s.read_line("Open connections: 2");
        s.read_line("Open connections: 1");
        assert!(s.connected());
        s.read_line("Open connections: 0\n");
        assert!(!s.connected() && !s.mirroring);
        assert_eq!(s.client, None);
        s.read_line("Open connections: lots");
        assert_eq!(s.connections, 0);
        // A name with brackets of its own.
        s.read_line("connection request from Ben (Work) (MacBookPro18,1) with deviceID = x");
        assert_eq!(s.client.as_deref(), Some("Ben (Work)"));
    }

    #[test]
    fn reads_the_songs_metadata() {
        let mut s = State::default();
        s.read_line("Open connections: 1");
        // Outside a metadata block, such lines are not a song's.
        s.read_line("Title: nothing");
        assert_eq!(s.track, None);
        s.read_line("==============Audio Metadata=============");
        s.read_line("1: dmap_tag [asal], 9");
        s.read_line("Album: Blue Hour");
        s.read_line("2: dmap_tag [asaa], 4");
        s.read_line("Album artist: Various");
        s.read_line("3: dmap_tag [asar], 5");
        s.read_line("Artist: Mia\u{7}");
        s.read_line("4: dmap_tag [minm], 12");
        s.read_line("Title: Night Train ");
        s.read_line("5: dmap_tag [astm], 4");
        s.read_line("00 03 f8 a0");
        let want = Track {
            title: Some("Night Train".into()),
            artist: Some("Mia".into()),
            album: Some("Blue Hour".into()),
        };
        assert_eq!(s.playing(), Some(&want));
        assert_eq!(s.track_serial, 1);
        // The next song starts empty (no old album left over).
        s.read_line("==============Audio Metadata=============");
        s.read_line("Title: Second");
        assert_eq!(s.track_serial, 2);
        assert_eq!(s.track.as_ref().and_then(|t| t.album.clone()), None);
        s.read_line("coverart size 51234 written to /cache/airplay/cover");
        assert_eq!(s.cover_serial, 1);
        // Not shown while a screen is mirrored, gone when the client leaves.
        s.mirroring = true;
        assert_eq!(s.playing(), None);
        s.mirroring = false;
        assert!(s.playing().is_some());
        s.read_line("Open connections: 0");
        assert_eq!(s.track, None);
        assert_eq!(s.playing(), None);
        // A block with only details we don't show.
        s.read_line("Open connections: 1");
        s.read_line("==============Audio Metadata=============");
        s.read_line("Genre: Jazz");
        assert_eq!(s.playing(), None);
    }

    #[test]
    fn cover_follows_the_file() {
        let dir = std::env::temp_dir().join(format!("curator-airplay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cover");
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 3, image::Rgba([200, 10, 10, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&file, &png).unwrap();
        let cover = Mutex::new(None);
        let mut s = State::default();
        s.read_line("Open connections: 1");
        s.read_line("==============Audio Metadata=============");
        s.read_line("Title: A");
        follow_cover(&cover, &s, &file);
        assert!(cover.lock().unwrap().is_none(), "no cover written yet");
        s.read_line("coverart size 99 written to x");
        follow_cover(&cover, &s, &file);
        let got = cover.lock().unwrap().clone().unwrap();
        assert_eq!((got.0, got.1.width, got.1.height), (1, 4, 3));
        s.read_line("Open connections: 0");
        follow_cover(&cover, &s, &file);
        assert!(cover.lock().unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reports_problems() {
        let mut s = State::default();
        s.read_line("Is another instance of UxPlay running with the same DeviceID (MAC address) or using same network ports?");
        assert!(s.problem.is_some() && s.broken);
        let mut s = State::default();
        s.read_line("*** ERROR: Error initialising socket 98");
        assert!(s.problem.is_some() && s.broken);
    }

    #[test]
    fn network_names() {
        assert_eq!(network_name("Wohnzimmer"), "Wohnzimmer");
        assert_eq!(network_name("  "), "curator");
        assert_eq!(network_name("a.b\nc"), "a b c");
        assert_eq!(
            network_name("Thees & Enno Medienzeit 🚀"),
            "Thees & Enno Medienzeit"
        );
        assert_eq!(network_name("🎬 Kino ✨ Zimmer"), "Kino Zimmer");
        assert_eq!(network_name("🚀"), "curator");
        assert_eq!(network_name("Café Müller's TV"), "Café Müller's TV");
        assert!(network_name(&"ä".repeat(50)).len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn command_reads_no_user_files() {
        let cmd = command(
            "TV",
            Path::new("/cache/uxplayrc"),
            Path::new("/cache/cover"),
            true,
        );
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for want in [
            "-n",
            "TV",
            "-nh",
            "-d",
            "-vsync",
            "no",
            "-p",
            "-vs",
            "waylandsink",
            "-ca",
            "/cache/cover",
        ] {
            assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
        }
        // No key, register or DACP files (they would be written into the home folder).
        for not in ["-key", "-reg", "-dacp", "-vdmp", "-admp"] {
            assert!(!args.iter().any(|a| a == not), "{not}");
        }
        let rc = cmd
            .get_envs()
            .find(|(k, _)| *k == "UXPLAYRC")
            .and_then(|(_, v)| v);
        assert_eq!(rc, Some(std::ffi::OsStr::new("/cache/uxplayrc")));
        assert!(!args.iter().any(|a| a == "-fs"), "-fs breaks waylandsink");
        let x11 = command("TV", Path::new("/x"), Path::new("/c"), false);
        assert!(!x11.get_args().any(|a| a == "waylandsink"));
        assert!(x11.get_args().any(|a| a == "-fs"));
    }
}
