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

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// After a crash, wait this long before starting UxPlay again (it may be port trouble).
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Longest accepted network name (mDNS labels are at most 63 bytes).
const MAX_NAME_BYTES: usize = 60;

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
}

impl State {
    /// Follow one line of UxPlay's output.
    pub fn read_line(&mut self, line: &str) {
        let line = line.trim();
        if let Some(n) = line.strip_prefix("Open connections:") {
            if let Ok(n) = n.trim().parse() {
                self.connections = n;
                if n == 0 {
                    self.client = None;
                    self.mirroring = false;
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
            || (line.contains("dnssd") && line.contains("ERROR"))
        {
            self.problem = Some(line.chars().take(200).collect());
        }
    }

    pub fn connected(&self) -> bool {
        self.connections > 0
    }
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

/// The network name: the home screen's title, cleaned for mDNS.
pub fn network_name(title: &str) -> String {
    let mut name: String = title
        .chars()
        .filter(|c| !c.is_control() && *c != '.')
        .collect();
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

/// The UxPlay command (`wayland`: a Wayland session without X11, as in the kiosk).
pub fn command(name: &str, rc_file: &Path, wayland: bool) -> Command {
    let mut cmd = if find("stdbuf").is_some() {
        let mut c = Command::new("stdbuf");
        c.arg("-oL").arg("uxplay");
        c
    } else {
        Command::new("uxplay")
    };
    // `-p`: the fixed ports (TCP 7000, 7001, 7100; UDP 6000, 6001, 7011), which
    // `scripts/firewall.sh open airplay` opens in ufw; without it UxPlay picks random ones.
    cmd.arg("-n")
        .arg(name)
        .arg("-nh")
        .arg("-fs")
        .arg("-d")
        .arg("-p");
    if wayland {
        // autovideosink may pick a sink that needs X11.
        cmd.arg("-vs").arg("waylandsink");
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
    /// The last crash (no restart before `RETRY_AFTER`).
    failed_at: Option<Instant>,
}

impl Default for AirPlay {
    fn default() -> Self {
        Self {
            child: None,
            name: String::new(),
            state: Arc::new(Mutex::new(State::default())),
            failed_at: None,
        }
    }
}

impl AirPlay {
    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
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
        let wayland =
            std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_some();
        let mut cmd = command(name, &rc, wayland);
        log::info!("AirPlay on: {cmd:?}");
        self.reset_state();
        self.state.lock().unwrap_or_else(|p| p.into_inner()).problem = None;
        match cmd.spawn() {
            Ok(mut child) => {
                if let Some(out) = child.stdout.take() {
                    let state = Arc::clone(&self.state);
                    std::thread::spawn(move || {
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            let changed = {
                                let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
                                let before = s.clone();
                                s.read_line(&line);
                                *s != before
                            };
                            if changed {
                                log::info!("AirPlay: {}", line.trim());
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
    fn reports_problems() {
        let mut s = State::default();
        s.read_line("Is another instance of UxPlay running with the same DeviceID (MAC address) or using same network ports?");
        assert!(s.problem.is_some());
    }

    #[test]
    fn network_names() {
        assert_eq!(network_name("Wohnzimmer"), "Wohnzimmer");
        assert_eq!(network_name("  "), "curator");
        assert_eq!(network_name("a.b\nc"), "abc");
        assert!(network_name(&"ä".repeat(50)).len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn command_reads_no_user_files() {
        let cmd = command("TV", Path::new("/cache/uxplayrc"), true);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for want in ["-n", "TV", "-nh", "-fs", "-d", "-p", "-vs", "waylandsink"] {
            assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
        }
        // No key, register or DACP files (they would be written into the home folder).
        for not in ["-key", "-reg", "-dacp", "-vdmp", "-admp", "-ca"] {
            assert!(!args.iter().any(|a| a == not), "{not}");
        }
        let rc = cmd
            .get_envs()
            .find(|(k, _)| *k == "UXPLAYRC")
            .and_then(|(_, v)| v);
        assert_eq!(rc, Some(std::ffi::OsStr::new("/cache/uxplayrc")));
        let x11 = command("TV", Path::new("/x"), false);
        assert!(!x11.get_args().any(|a| a == "waylandsink"));
    }
}
