//! X11-only programs in the kiosk session.
//!
//! The kiosk (cage 0.1.5) has no X11 (`DISPLAY` is unset): its own Xwayland support segfaults
//! as soon as an X11 client closes, which ends the whole session. Many games only speak X11
//! (Godot 3, older SDL/Unity builds), so a registered program is started through
//! `curator --x11-session <width>x<height> -- <command> <args…>`: a private, rootful, fullscreen Xwayland
//! (to cage just one more Wayland window), a tiny window manager in this process that makes
//! every window fill the screen and gets it the keyboard, then the program with `DISPLAY`
//! set. Wayland programs still find `WAYLAND_DISPLAY` and open their own window on top.
//! When the program exits, the X server goes too. The process is renamed `curator-x11`, so
//! the admin panel doesn't take it for a second media center.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConfigureNotifyEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, PropMode, StackMode, Window,
    WindowClass,
};
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

/// First argument of the wrapper mode (`main`).
pub const SESSION_FLAG: &str = "--x11-session";

const COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether programs need an X server of their own: a Wayland session without X11.
pub fn wanted(display: Option<&OsStr>, wayland_display: Option<&OsStr>) -> bool {
    display.is_none_or(OsStr::is_empty) && wayland_display.is_some_and(|w| !w.is_empty())
}

/// The program to start a registered program with: ourselves in wrapper mode when this
/// session has no X11 and Xwayland is installed; `None`: start it directly.
pub fn session_program() -> Option<OsString> {
    let wanted = wanted(
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
    );
    if !wanted || find_in_path("Xwayland").is_none() {
        return None;
    }
    let cwd = std::env::current_dir().ok();
    self_program(std::env::args_os().next(), cwd.as_deref())
        .or_else(|| std::env::current_exe().ok().map(PathBuf::into_os_string))
}

/// How to start ourselves again from another folder (the program's start folder): a
/// relative `argv[0]` is made absolute, a bare name is looked up in `PATH` again. Not
/// `/proc/self/exe` first: after an update it names the deleted old file.
fn self_program(argv0: Option<OsString>, cwd: Option<&Path>) -> Option<OsString> {
    let argv0 = argv0.filter(|a| !a.is_empty())?;
    let path = Path::new(&argv0);
    if path.is_absolute() || !argv0.as_encoded_bytes().contains(&b'/') {
        return Some(argv0);
    }
    Some(cwd?.join(path).into_os_string())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Wrapper mode: `args` are the screen size (`1920x1080`: rootful Xwayland doesn't take the
/// output's), `--`, the program and its arguments. Returns the exit code to end with: the
/// program's.
pub fn run_session(args: &[OsString]) -> i32 {
    // SAFETY: prctl(PR_SET_NAME) only renames this thread (the main one: the process).
    unsafe {
        libc::prctl(libc::PR_SET_NAME, c"curator-x11".as_ptr());
    }
    let (geometry, args) = match args {
        [size, dashes, rest @ ..] if dashes == "--" => (parse_size(size), rest),
        _ => (None, args),
    };
    let Some((program, program_args)) = args.split_first() else {
        log::error!("{SESSION_FLAG}: no program given");
        return 2;
    };
    // A handler (not SIG_IGN, which the program would inherit): stopping signals the whole
    // group, so the program gets it too; we stay to clean up after it.
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler only stores into an atomic.
        unsafe {
            libc::signal(signal, on_stop_signal as *const () as libc::sighandler_t);
        }
    }

    let mut cmd = Command::new(program);
    cmd.args(program_args);
    die_with_parent(&mut cmd);
    let session = match Session::start(geometry) {
        Ok(session) => {
            cmd.env("DISPLAY", format!(":{}", session.display))
                .env("XAUTHORITY", &session.auth);
            Some(session)
        }
        Err(e) => {
            log::warn!("no X server for the program ({e}); starting it without");
            None
        }
    };
    let code = match cmd.spawn() {
        Ok(child) => wait(child),
        Err(e) => {
            log::error!("could not start {}: {e}", program.to_string_lossy());
            127
        }
    };
    drop(session);
    code
}

fn wait(mut child: Child) -> i32 {
    let mut forwarded = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("waiting for the program: {e}");
                return 1;
            }
        }
        if STOP.load(Ordering::SeqCst) && !forwarded {
            forwarded = true;
            if let Ok(pid) = libc::pid_t::try_from(child.id()) {
                // SAFETY: plain kill(2) on our own child.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Children end with us (the media center ends us the same way).
fn die_with_parent(cmd: &mut Command) {
    // SAFETY: prctl is async-signal-safe and touches only the new process.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// The private X server; stopped (and its cookie file removed) when dropped.
struct Session {
    server: Child,
    display: u32,
    auth: PathBuf,
}

impl Session {
    fn start(geometry: Option<(u16, u16)>) -> std::io::Result<Session> {
        let xwayland = find_in_path("Xwayland")
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no Xwayland"))?;
        let cookie = random_cookie()?;
        let auth = dirs::runtime_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("curator-x11-{}.auth", std::process::id()));
        write_auth_file(&auth, &cookie)?;
        let started = start_server(&xwayland, &auth, geometry);
        let (server, display) = match started {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_file(&auth);
                return Err(e);
            }
        };
        let session = Session {
            server,
            display,
            auth,
        };
        let wm = WindowManager::connect(session.display, &cookie)
            .map_err(|e| std::io::Error::other(format!("window manager: {e}")));
        match wm {
            Ok(wm) => {
                std::thread::spawn(move || wm.run());
            }
            // The program can still run, just without fullscreen windows.
            Err(e) => log::warn!("{e}"),
        }
        log::info!("X server :{} for the program", session.display);
        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(pid) = libc::pid_t::try_from(self.server.id()) {
            // SAFETY: plain kill(2) on our own child.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if !matches!(self.server.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if matches!(self.server.try_wait(), Ok(None)) {
            let _ = self.server.kill();
            let _ = self.server.wait();
        }
        let _ = std::fs::remove_file(&self.auth);
    }
}

/// Start Xwayland on a free display (it picks one and writes it to `-displayfd`).
fn start_server(
    xwayland: &Path,
    auth: &Path,
    geometry: Option<(u16, u16)>,
) -> std::io::Result<(Child, u32)> {
    let mut fds = [0; 2];
    // SAFETY: pipe(2) fills the two descriptors, which we own from here on.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both are fresh descriptors from pipe(2), owned by nobody else.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // Only the write end goes to Xwayland.
    // SAFETY: fcntl on our own descriptor.
    unsafe {
        libc::fcntl(read.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let mut cmd = Command::new(xwayland);
    cmd.args(["-fullscreen", "-noreset", "-nolisten", "tcp", "-auth"])
        .arg(auth);
    if let Some((w, h)) = geometry {
        cmd.arg("-geometry").arg(format!("{w}x{h}"));
    }
    cmd.arg("-displayfd")
        .arg(write.as_raw_fd().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Every start prints keymap warnings; errors show as the program failing.
        .stderr(Stdio::null());
    die_with_parent(&mut cmd);
    let mut server = cmd.spawn()?;
    drop(write);
    match read_display(read, SERVER_START_TIMEOUT) {
        Ok(display) => Ok((server, display)),
        Err(e) => {
            let _ = server.kill();
            let _ = server.wait();
            Err(e)
        }
    }
}

/// The display number Xwayland writes (`"57\n"`) once it accepts connections.
fn read_display(read: OwnedFd, timeout: Duration) -> std::io::Result<u32> {
    let deadline = Instant::now() + timeout;
    let mut file = std::fs::File::from(read);
    let mut text = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Xwayland didn't start",
            ));
        }
        let mut poll = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = libc::c_int::try_from(left.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: one pollfd that lives on the stack for the call.
        if unsafe { libc::poll(&mut poll, 1, ms) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        let mut buf = [0u8; 16];
        let n = file.read(&mut buf)?;
        text.extend_from_slice(&buf[..n]);
        if let Some(display) = parse_display(&text) {
            return Ok(display);
        }
        if n == 0 || text.len() > 32 {
            return Err(std::io::Error::other("Xwayland exited without a display"));
        }
    }
}

/// `1920x1080`, as `program_command` passes it.
fn parse_size(text: &OsStr) -> Option<(u16, u16)> {
    let (w, h) = text.to_str()?.split_once('x')?;
    let size = (w.parse().ok()?, h.parse().ok()?);
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn parse_display(text: &[u8]) -> Option<u32> {
    let line = text.strip_suffix(b"\n")?;
    std::str::from_utf8(line).ok()?.trim().parse().ok()
}

fn random_cookie() -> std::io::Result<[u8; 16]> {
    let mut cookie = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut cookie)?;
    Ok(cookie)
}

/// One Xauthority entry for any display of this computer (`FamilyWild`, no number): the
/// X server loads it with `-auth`, the program finds it through `XAUTHORITY`.
fn auth_entry(cookie: &[u8]) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.extend_from_slice(&0xffffu16.to_be_bytes());
    for field in [&b""[..], b"", COOKIE_NAME, cookie] {
        let len = u16::try_from(field.len()).expect("Xauthority fields are a few bytes");
        entry.extend_from_slice(&len.to_be_bytes());
        entry.extend_from_slice(field);
    }
    entry
}

fn write_auth_file(path: &Path, cookie: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&auth_entry(cookie))
}

/// Where a window goes: dialogs (`WM_TRANSIENT_FOR`) keep their size, centered; everything
/// else fills the screen.
fn place(transient: bool, size: (u16, u16), screen: (u16, u16)) -> (i16, i16, u16, u16) {
    if !transient {
        return (0, 0, screen.0, screen.1);
    }
    let w = size.0.clamp(1, screen.0.max(1));
    let h = size.1.clamp(1, screen.1.max(1));
    let x = i16::try_from((screen.0 - w) / 2).unwrap_or(0);
    let y = i16::try_from((screen.1 - h) / 2).unwrap_or(0);
    (x, y, w, h)
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_STATE,
        UTF8_STRING,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_NAME,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_ACTIVE_WINDOW,
    }
}

/// Just enough of a window manager for one fullscreen program: fill the screen, raise and
/// focus the newest window, say that fullscreen is supported (EWMH).
struct WindowManager {
    conn: RustConnection,
    root: Window,
    screen: (u16, u16),
    atoms: Atoms,
    /// Mapped windows, newest last, and whether each is a dialog.
    windows: Vec<(Window, bool)>,
}

impl WindowManager {
    fn connect(display: u32, cookie: &[u8]) -> Result<WindowManager, Box<dyn std::error::Error>> {
        let stream = std::os::unix::net::UnixStream::connect(format!("/tmp/.X11-unix/X{display}"))?;
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let conn = RustConnection::connect_to_stream_with_auth_info(
            stream,
            0,
            COOKIE_NAME.to_vec(),
            cookie.to_vec(),
        )?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let screen = &conn.setup().roots[0];
        let (root, size) = (
            screen.root,
            (screen.width_in_pixels, screen.height_in_pixels),
        );
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(
                EventMask::SUBSTRUCTURE_REDIRECT
                    | EventMask::SUBSTRUCTURE_NOTIFY
                    | EventMask::STRUCTURE_NOTIFY,
            ),
        )?
        .check()?;
        let check = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            check,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )?;
        for window in [root, check] {
            conn.change_property32(
                PropMode::REPLACE,
                window,
                atoms._NET_SUPPORTING_WM_CHECK,
                AtomEnum::WINDOW,
                &[check],
            )?;
        }
        conn.change_property8(
            PropMode::REPLACE,
            check,
            atoms._NET_WM_NAME,
            atoms.UTF8_STRING,
            b"curator",
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            root,
            atoms._NET_SUPPORTED,
            AtomEnum::ATOM,
            &[
                atoms._NET_SUPPORTING_WM_CHECK,
                atoms._NET_WM_STATE,
                atoms._NET_WM_STATE_FULLSCREEN,
                atoms._NET_ACTIVE_WINDOW,
            ],
        )?;
        conn.flush()?;
        Ok(WindowManager {
            conn,
            root,
            screen: size,
            atoms,
            windows: Vec::new(),
        })
    }

    /// Until the X server is gone.
    fn run(mut self) {
        while let Ok(event) = self.conn.wait_for_event() {
            // Errors are about windows that are already gone.
            if let Err(e) = self.handle(event) {
                log::debug!("x11 window manager: {e}");
            }
        }
    }

    fn handle(&mut self, event: Event) -> Result<(), Box<dyn std::error::Error>> {
        match event {
            Event::MapRequest(e) => self.manage(e.window)?,
            Event::ConfigureRequest(e) => {
                if self.is_transient(e.window) {
                    self.conn.configure_window(
                        e.window,
                        &ConfigureWindowAux::from_configure_request(&e),
                    )?;
                } else {
                    self.fill(e.window)?;
                }
            }
            Event::ClientMessage(e) if e.type_ == self.atoms._NET_ACTIVE_WINDOW => {
                if let Some(i) = self.windows.iter().position(|(w, _)| *w == e.window) {
                    let entry = self.windows.remove(i);
                    self.windows.push(entry);
                    self.raise_and_focus(e.window)?;
                }
            }
            Event::UnmapNotify(e) => self.forget(e.window)?,
            Event::DestroyNotify(e) => self.forget(e.window)?,
            Event::ConfigureNotify(e) if e.window == self.root => {
                self.screen = (e.width, e.height);
                let full: Vec<Window> = self
                    .windows
                    .iter()
                    .filter(|(_, transient)| !transient)
                    .map(|(w, _)| *w)
                    .collect();
                for window in full {
                    self.fill(window)?;
                }
            }
            _ => {}
        }
        self.conn.flush()?;
        Ok(())
    }

    fn is_transient(&self, window: Window) -> bool {
        self.conn
            .get_property(
                false,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.value_len > 0)
    }

    fn manage(&mut self, window: Window) -> Result<(), Box<dyn std::error::Error>> {
        let transient = self.is_transient(window);
        let geometry = self.conn.get_geometry(window)?.reply()?;
        let (x, y, w, h) = place(transient, (geometry.width, geometry.height), self.screen);
        self.conn.configure_window(
            window,
            &ConfigureWindowAux::new()
                .x(i32::from(x))
                .y(i32::from(y))
                .width(u32::from(w))
                .height(u32::from(h))
                .border_width(0),
        )?;
        if !transient {
            self.conn.change_property32(
                PropMode::REPLACE,
                window,
                self.atoms._NET_WM_STATE,
                AtomEnum::ATOM,
                &[self.atoms._NET_WM_STATE_FULLSCREEN],
            )?;
        }
        // ICCCM: NormalState, no icon window.
        self.conn.change_property32(
            PropMode::REPLACE,
            window,
            self.atoms.WM_STATE,
            self.atoms.WM_STATE,
            &[1, 0],
        )?;
        self.conn.map_window(window)?;
        self.windows.retain(|(w, _)| *w != window);
        self.windows.push((window, transient));
        self.raise_and_focus(window)
    }

    /// Fill the screen, and tell the program so even when nothing changed (ICCCM 4.1.5).
    fn fill(&self, window: Window) -> Result<(), Box<dyn std::error::Error>> {
        let (x, y, w, h) = place(false, (0, 0), self.screen);
        self.conn.configure_window(
            window,
            &ConfigureWindowAux::new()
                .x(i32::from(x))
                .y(i32::from(y))
                .width(u32::from(w))
                .height(u32::from(h))
                .border_width(0),
        )?;
        let notify = ConfigureNotifyEvent {
            response_type: x11rb::protocol::xproto::CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: window,
            window,
            above_sibling: x11rb::NONE,
            x,
            y,
            width: w,
            height: h,
            border_width: 0,
            override_redirect: false,
        };
        self.conn
            .send_event(false, window, EventMask::STRUCTURE_NOTIFY, notify)?;
        Ok(())
    }

    fn raise_and_focus(&self, window: Window) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.configure_window(
            window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )?;
        self.conn
            .set_input_focus(InputFocus::PARENT, window, CURRENT_TIME)?;
        Ok(())
    }

    fn forget(&mut self, window: Window) -> Result<(), Box<dyn std::error::Error>> {
        let before = self.windows.len();
        self.windows.retain(|(w, _)| *w != window);
        if self.windows.len() != before
            && let Some(&(top, _)) = self.windows.last()
        {
            self.raise_and_focus(top)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_wayland_sessions_without_x11_need_a_server() {
        let some = |s: &'static str| Some(OsStr::new(s));
        assert!(wanted(None, some("wayland-0")));
        assert!(wanted(some(""), some("wayland-0")));
        assert!(!wanted(some(":0"), some("wayland-0")));
        assert!(!wanted(some(":0"), None));
        assert!(!wanted(None, None));
        assert!(!wanted(None, some("")));
    }

    #[test]
    fn starts_itself_again_from_any_folder() {
        let cwd = Path::new("/home/me/src");
        let run = |a: &str| self_program(Some(a.into()), Some(cwd));
        assert_eq!(
            run("/opt/curator/bin/curator"),
            Some("/opt/curator/bin/curator".into())
        );
        assert_eq!(run("curator"), Some("curator".into()));
        assert_eq!(
            run("target/debug/curator"),
            Some("/home/me/src/target/debug/curator".into())
        );
        assert_eq!(self_program(Some("".into()), Some(cwd)), None);
        assert_eq!(self_program(Some("./curator".into()), None), None);
    }

    #[test]
    fn reads_the_screen_size() {
        assert_eq!(parse_size(OsStr::new("1920x1080")), Some((1920, 1080)));
        assert_eq!(parse_size(OsStr::new("0x1080")), None);
        assert_eq!(parse_size(OsStr::new("1920")), None);
        assert_eq!(parse_size(OsStr::new("--")), None);
    }

    #[test]
    fn reads_the_display_number() {
        assert_eq!(parse_display(b"57\n"), Some(57));
        assert_eq!(parse_display(b"5"), None);
        assert_eq!(parse_display(b"x\n"), None);
    }

    #[test]
    fn xauthority_entry_is_a_wildcard_cookie() {
        let cookie = [7u8; 16];
        let entry = auth_entry(&cookie);
        let mut expected = vec![0xff, 0xff, 0, 0, 0, 0, 0, 18];
        expected.extend_from_slice(b"MIT-MAGIC-COOKIE-1");
        expected.extend_from_slice(&[0, 16]);
        expected.extend_from_slice(&cookie);
        assert_eq!(entry, expected);
    }

    #[test]
    fn windows_fill_the_screen_and_dialogs_are_centered() {
        let screen = (1920, 1080);
        assert_eq!(place(false, (640, 360), screen), (0, 0, 1920, 1080));
        assert_eq!(place(true, (640, 360), screen), (640, 360, 640, 360));
        // A dialog bigger than the screen is cut to it.
        assert_eq!(place(true, (4000, 3000), screen), (0, 0, 1920, 1080));
        assert_eq!(place(true, (0, 0), screen), (959, 539, 1, 1));
    }
}
