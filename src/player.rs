//! Launching players: Blu-ray (mpv / VLC), video files (mpv) and music (mpv without window).
//!
//! Decryption: MakeMKV's `libmmbd` stands in for `libaacs`/`libbdplus`. libbluray loads it when
//! `LIBAACS_PATH`/`LIBBDPLUS_PATH` are set to `libmmbd`, so no system library is replaced.
//! `libmmbd` itself talks to `makemkvcon`, so MakeMKV must be installed (see `scripts/setup.sh`).
//!
//! Players:
//! - **Main movie** → `mpv bd://mpls/<playlist>`: plays the main movie directly, no menus.
//! - **Disc menu** → `vlc bluray://<device>`: regular start with full disc menus (BD-J menus
//!   need Java and libbluray's BD-J support).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::makemkv::DiscInfo;

/// Keep mpv from writing next to the media (screenshots, watch-later files): everything
/// goes into our cache dir. See "Non-destructive" in CLAUDE.md.
fn mpv_no_writes(cmd: &mut Command, cache_dir: Option<&Path>) {
    if let Some(dir) = cache_dir {
        cmd.arg(format!(
            "--screenshot-dir={}",
            dir.join("screenshots").display()
        ))
        .arg(format!(
            "--watch-later-dir={}",
            dir.join("watch_later").display()
        ));
    }
    cmd.arg("--no-save-position-on-quit");
}

/// Extra mpv key bindings (written into our cache dir by `store::prepare_player_cache`):
/// Esc, Backspace and the back keys of remotes, gamepads and mice close the video, and so
/// does a right click (the "return" button of air-mouse remotes). The
/// position is kept: the resume monitor saves it when mpv closes. mpv's defaults stay active,
/// except the console (` and :), whose `run` command could start any program (kiosk escape).
/// The remote's next/previous keys jump between chapters (as via MPRIS, see `mpv_media_key`).
/// The volume keys change the system volume (`volume`), not mpv's own, so they're ignored here.
pub const MPV_INPUT_CONF: &str = "\
ESC quit
BS quit
BACK quit
GAMEPAD_BACK quit
MBTN_BACK quit
MBTN_RIGHT quit
` ignore
: ignore
NEXT add chapter 1
PREV add chapter -1
VOLUME_UP ignore
VOLUME_DOWN ignore
MUTE ignore
";
pub const MPV_INPUT_CONF_NAME: &str = "mpv-input.conf";

/// Exit code of a player / the website window when the remote's home button was held for
/// 3 s: the media center then shows the home screen (instead of the folder the video came
/// from). Same value in `web/src/main.rs`.
pub const EXIT_GO_HOME: i32 = 4;

/// mpv script (written next to `MPV_INPUT_CONF`): holding the home button (`HOMEPAGE`,
/// XF86HomePage) for 3 s quits with `EXIT_GO_HOME`. Plain input.conf bindings can't tell a
/// held key from a press.
pub const MPV_HOME_SCRIPT: &str = r#"-- curator: hold the remote's home button for 3 s to go to the home screen.
local timer = nil
mp.add_forced_key_binding("HOMEPAGE", "curator-home", function(e)
    if e.event == "down" then
        if timer then timer:kill() end
        mp.osd_message("{hold}", 3)
        timer = mp.add_timeout(3, function() mp.commandv("quit", "4") end)
    elseif e.event == "up" then
        if timer then timer:kill() end
        timer = nil
        mp.osd_message("")
    end
end, { complex = true })
"#;
pub const MPV_HOME_SCRIPT_NAME: &str = "curator-home.lua";

/// `MPV_HOME_SCRIPT` with the hint in the interface language.
pub fn mpv_home_script() -> String {
    let hold = crate::tr!("Keep holding to go to the home screen…")
        .replace(['\\', '"'], "")
        .replace('\n', " ");
    MPV_HOME_SCRIPT.replace("{hold}", &hold)
}

/// Forward a media key to the running video (mpv's IPC socket, see `resume`): play/pause,
/// next/previous chapter. Does nothing if mpv isn't listening (VLC, already closed).
pub fn mpv_media_key(socket: &Path, key: crate::mpris::MediaCommand) {
    use crate::mpris::MediaCommand;
    let command = match key {
        MediaCommand::PlayPause => serde_json::json!(["cycle", "pause"]),
        MediaCommand::Play => serde_json::json!(["set", "pause", "no"]),
        MediaCommand::Pause => serde_json::json!(["set", "pause", "yes"]),
        MediaCommand::Next => serde_json::json!(["add", "chapter", 1]),
        MediaCommand::Previous => serde_json::json!(["add", "chapter", -1]),
        MediaCommand::Stop => return, // handled by the "Playing…" screen
    };
    mpv_send(socket, &command);
}

/// A media key while TV runs: next / previous switch the channel (`broadcast::tv_script`),
/// the others work as in a video.
pub fn mpv_tv_key(socket: &Path, key: crate::mpris::MediaCommand) {
    use crate::mpris::MediaCommand;
    let step = match key {
        MediaCommand::Next => "1",
        MediaCommand::Previous => "-1",
        _ => return mpv_media_key(socket, key),
    };
    mpv_send(
        socket,
        &serde_json::json!(["script-message", "curator-tv-step", step]),
    );
}

/// Show a short text in the running video (e.g. the new volume).
pub fn mpv_show_text(socket: &Path, text: &str) {
    mpv_send(socket, &serde_json::json!(["show-text", text, 2000]));
}

/// Send one command to mpv's IPC socket; does nothing if mpv isn't listening.
fn mpv_send(socket: &Path, command: &serde_json::Value) {
    use std::io::Write;
    let result = std::os::unix::net::UnixStream::connect(socket).and_then(|mut stream| {
        stream.set_write_timeout(Some(std::time::Duration::from_millis(500)))?;
        writeln!(stream, "{}", serde_json::json!({ "command": command }))
    });
    if let Err(e) = result {
        log::debug!("command for mpv: {e}");
    }
}

/// mpv for a movie (disc main movie or video file): fullscreen, languages, resume position,
/// IPC socket for position tracking, nothing written next to the media.
/// PipeWire stream properties for mpv's videos: the role music and radio have.
/// WirePlumber keeps volume, mute and output per role (`restore-stream`), and mpv says
/// "Movie" for anything with a picture; a "Movie" entry saved muted (or on another output)
/// silenced every video while music and radio played and the system volume said 100 %.
/// One role for everything we play: the sound of videos is the sound of music.
pub const MPV_PIPEWIRE_PROPS: &str = "{ media.role = \"Music\" }";

fn mpv_movie(movie: &MovieOptions) -> Command {
    let mut cmd = Command::new("mpv");
    cmd.env("PIPEWIRE_PROPS", MPV_PIPEWIRE_PROPS);
    cmd.arg("--fullscreen")
        .arg("--no-terminal")
        // GPU first; then SDL/X11. The old Xv/VDPAU outputs are skipped: without a usable GPU
        // (e.g. remote desktop) mpv hung there with a tiny, invisible window.
        .arg("--vo=gpu-next,gpu,sdl,x11")
        // No mouse cursor over the video (an air-mouse remote moves it all the time, so
        // hiding it after a moment of rest isn't enough); clicks still work.
        .arg("--cursor-autohide=always");
    mpv_no_writes(&mut cmd, movie.cache_dir);
    if let Some(dir) = movie.cache_dir {
        // Esc / Backspace / remote "back" close the video (see MPV_INPUT_CONF).
        cmd.arg(format!(
            "--input-conf={}",
            dir.join(MPV_INPUT_CONF_NAME).display()
        ))
        .arg(format!(
            "--script={}",
            dir.join(MPV_HOME_SCRIPT_NAME).display()
        ));
    }
    if let Some(start) = movie.start_secs {
        cmd.arg(format!("--start={start:.1}"));
    }
    if let Some(socket) = movie.ipc_socket {
        cmd.arg(format!("--input-ipc-server={}", socket.display()));
    }
    language_args(&mut cmd, movie.audio_languages, movie.subtitle_languages);
    if let Some(pick) = movie.audio_track {
        cmd.arg(format!("--aid={}", pick.arg()));
    }
    if let Some(pick) = movie.subtitle_track {
        cmd.arg(format!("--sid={}", pick.arg()));
    }
    cmd
}

fn language_args(cmd: &mut Command, audio: &[String], subtitles: &[String]) {
    if !audio.is_empty() {
        cmd.arg(format!("--alang={}", language_list(audio)));
    }
    if !subtitles.is_empty() {
        cmd.arg(format!("--slang={}", language_list(subtitles)));
    }
}

/// mpv reading a video's tracks for the start options (`tracks::probe`): no window, no
/// sound, paused; `script` prints the list and quits. The languages are the ones playing
/// uses, so mpv preselects the same tracks.
pub fn probe_tracks_command(
    file: &Path,
    script: &Path,
    audio_languages: &[String],
    subtitle_languages: &[String],
    cache_dir: &Path,
) -> Command {
    let mut cmd = Command::new("mpv");
    cmd.arg("--vo=null")
        .arg("--ao=null")
        .arg("--pause")
        .arg("--idle=no")
        .arg("--force-window=no")
        .arg("--input-terminal=no")
        .arg("--msg-level=all=no")
        .arg("--load-scripts=no")
        .arg("--resume-playback=no")
        .arg(format!("--script={}", script.display()));
    mpv_no_writes(&mut cmd, Some(cache_dir));
    language_args(&mut cmd, audio_languages, subtitle_languages);
    cmd.arg("--").arg(file);
    cmd
}

/// A video file from a folder, played like the disc's main movie (same mpv setup).
pub fn video_file_command(file: &Path, movie: &MovieOptions) -> Command {
    let mut cmd = mpv_movie(movie);
    // "--" so that no file name can ever be read as an option.
    cmd.arg("--").arg(file);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    cmd
}

/// TV: a channel's stream, fullscreen like a movie (languages, keys, home button), plus
/// `script` (`broadcast::tv_script`), which switches channels. mpv stays open when a stream
/// fails or ends (`--idle`), so the script can say so and the next channel is one press away.
/// No youtube-dl (it would only be one more program fetching things).
pub fn tv_command(url: &str, title: &str, script: &Path, movie: &MovieOptions) -> Command {
    let mut cmd = mpv_movie(movie);
    cmd.arg("--idle=yes")
        .arg("--force-window=yes")
        .arg("--ytdl=no")
        .arg(format!("--force-media-title={title}"))
        .arg(format!("--script={}", script.display()))
        .arg("--")
        .arg(url);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    cmd
}

/// Radio: a station's stream without any window, controlled over the IPC socket like the
/// music player.
pub fn radio_command(url: &str, ipc_socket: &Path, cache_dir: Option<&Path>) -> Command {
    let mut cmd = Command::new("mpv");
    cmd.args([
        "--no-video",
        "--force-window=no",
        "--audio-display=no",
        "--no-terminal",
        "--idle=no",
        "--ytdl=no",
    ])
    .arg(format!("--input-ipc-server={}", ipc_socket.display()));
    mpv_no_writes(&mut cmd, cache_dir);
    cmd.arg("--").arg(url);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    cmd
}

/// A registered program: its command and arguments as they are, never through a shell.
/// In the kiosk (Wayland, no X11) it runs in an X server of its own (`x11.rs`), so X11-only
/// programs work too.
/// `screen`: its size in pixels.
pub fn program_command(program: &crate::config::ProgramSettings, screen: [u32; 2]) -> Command {
    program_command_via(program, crate::x11::session_program(), screen)
}

/// `x11_session`: ourselves, to start it in its own X server; `None`: directly.
fn program_command_via(
    program: &crate::config::ProgramSettings,
    x11_session: Option<std::ffi::OsString>,
    screen: [u32; 2],
) -> Command {
    let mut cmd = match x11_session {
        Some(curator) => {
            let mut cmd = Command::new(curator);
            cmd.arg(crate::x11::SESSION_FLAG)
                .arg(format!("{}x{}", screen[0], screen[1]))
                .arg("--")
                .arg(&program.command);
            cmd
        }
        None => Command::new(&program.command),
    };
    cmd.args(&program.args);
    if let Some(dir) = &program.working_dir {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    supervise(&mut cmd);
    cmd
}

/// A program or emulator gets its own process group (`signal_group` reaches everything it
/// starts) and ends with the media center.
pub fn supervise(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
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

/// Ask a process that listens on its standard input to quit by itself (RetroArch: only
/// that way it saves where the game was). `false`: it doesn't listen, or is gone.
pub fn ask_to_stop(child: &mut std::process::Child) -> bool {
    use std::io::Write;
    child.stdin.as_mut().is_some_and(|stdin| {
        stdin
            .write_all(b"QUIT\n")
            .and_then(|()| stdin.flush())
            .is_ok()
    })
}

/// Signal a program's whole process group. `false`: there is none (e.g. a player, which
/// isn't the leader of a group, or everything in it has ended).
pub fn signal_group(pid: u32, signal: i32) -> bool {
    match libc::pid_t::try_from(pid) {
        // SAFETY: plain kill(2); the group of our own child, never 0 or 1.
        Ok(pid) if pid > 1 => unsafe { libc::kill(-pid, signal) == 0 },
        _ => false,
    }
}

/// After a program's main process ended: end what it left behind (its script may be gone
/// while the emulator it started still saves), by force after 2 s.
pub fn end_group(pid: u32) {
    if !signal_group(pid, libc::SIGTERM) {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if !signal_group(pid, 0) {
            return;
        }
    }
    log::warn!("program {pid}: leftover processes did not quit, killing them");
    signal_group(pid, libc::SIGKILL);
}

pub fn game_music_command(files: &[PathBuf], cache_dir: Option<&Path>) -> Option<Command> {
    use std::os::unix::process::CommandExt;
    if files.is_empty() {
        return None;
    }
    let mut cmd = Command::new("mpv");
    cmd.args([
        "--no-video",
        "--force-window=no",
        "--audio-display=no",
        "--no-terminal",
        "--idle=no",
        "--shuffle",
        "--loop-playlist=inf",
    ]);
    mpv_no_writes(&mut cmd, cache_dir);
    cmd.arg("--").args(files);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    // SAFETY: prctl is async-signal-safe and touches only the new process.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Some(cmd)
}

/// Music from a folder: mpv without any window, controlled by curator over its IPC
/// socket (curator shows the player screen). Plays `files` from `start` to the end.
pub fn audio_command(
    files: &[PathBuf],
    start: usize,
    ipc_socket: &Path,
    cache_dir: Option<&Path>,
) -> Option<Command> {
    let rest = files.get(start..).filter(|r| !r.is_empty())?;
    let mut cmd = Command::new("mpv");
    cmd.args([
        "--no-video",
        "--force-window=no",
        "--audio-display=no",
        "--no-terminal",
        "--idle=no",
    ])
    .arg(format!("--input-ipc-server={}", ipc_socket.display()));
    mpv_no_writes(&mut cmd, cache_dir);
    cmd.arg("--").args(rest);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    Some(cmd)
}

/// Key bindings of the screensaver's mpv (`screensaver_command`, which turns mpv's own
/// bindings off): every key, button and click ends it. Buttons only the remote's input device
/// reports (e.g. OK = KEY_SELECT) end it through the media center.
pub const MPV_SAVER_INPUT_CONF: &str = "\
ANY_UNICODE quit
ESC quit
ENTER quit
KP_ENTER quit
KP0 quit
KP1 quit
KP2 quit
KP3 quit
KP4 quit
KP5 quit
KP6 quit
KP7 quit
KP8 quit
KP9 quit
KP_UP quit
KP_DOWN quit
KP_LEFT quit
KP_RIGHT quit
SPACE quit
BS quit
TAB quit
UP quit
DOWN quit
LEFT quit
RIGHT quit
PGUP quit
PGDWN quit
HOME quit
END quit
INS quit
DEL quit
MENU quit
BACK quit
FORWARD quit
HOMEPAGE quit
SEARCH quit
PLAY quit
PAUSE quit
PLAYPAUSE quit
PLAYONLY quit
PAUSEONLY quit
STOP quit
NEXT quit
PREV quit
REWIND quit
VOLUME_UP quit
VOLUME_DOWN quit
MUTE quit
CHANNEL_UP quit
CHANNEL_DOWN quit
F1 quit
F2 quit
F3 quit
F4 quit
F5 quit
F6 quit
F7 quit
F8 quit
F9 quit
F10 quit
F11 quit
F12 quit
MBTN_LEFT quit
MBTN_RIGHT quit
MBTN_MID quit
MBTN_BACK quit
MBTN_FORWARD quit
WHEEL_UP quit
WHEEL_DOWN quit
GAMEPAD_ACTION_DOWN quit
GAMEPAD_ACTION_RIGHT quit
GAMEPAD_ACTION_LEFT quit
GAMEPAD_ACTION_UP quit
GAMEPAD_MENU quit
GAMEPAD_BACK quit
GAMEPAD_START quit
GAMEPAD_DPAD_UP quit
GAMEPAD_DPAD_DOWN quit
GAMEPAD_DPAD_LEFT quit
GAMEPAD_DPAD_RIGHT quit
CLOSE_WIN quit
";
pub const MPV_SAVER_INPUT_CONF_NAME: &str = "mpv-screensaver-input.conf";

/// The aerial screensaver: the downloaded videos without sound, in random order, looping, no
/// on-screen display, nothing written anywhere (see `screensaver`).
pub fn screensaver_command(files: &[PathBuf], cache_dir: Option<&Path>) -> Option<Command> {
    if files.is_empty() {
        return None;
    }
    let mut cmd = Command::new("mpv");
    cmd.args([
        "--fullscreen",
        "--no-terminal",
        "--vo=gpu-next,gpu,sdl,x11",
        "--hwdec=auto-safe",
        "--no-audio",
        "--shuffle",
        "--loop-playlist=inf",
        "--osd-level=0",
        "--osc=no",
        "--cursor-autohide=always",
        "--no-input-default-bindings",
        "--no-resume-playback",
        "--title=curator screensaver",
    ]);
    mpv_no_writes(&mut cmd, cache_dir);
    if let Some(dir) = cache_dir {
        cmd.arg(format!(
            "--input-conf={}",
            dir.join(MPV_SAVER_INPUT_CONF_NAME).display()
        ));
    }
    cmd.arg("--").args(files);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    Some(cmd)
}

/// End `makemkvcon guiserver` processes that outlived the player that started them.
///
/// libmmbd starts `makemkvcon guiserver` for each player; it puts itself into its own
/// process group and keeps running after the player exits (orphaned: its parent becomes
/// init or the user's service manager). Each one keeps the drive open, so later disc scans
/// hang and ejecting fails. Only our own user's orphaned guiservers are ended; a guiserver
/// whose player still runs has that player as its parent and is left alone.
pub fn stop_leftover_makemkv_servers() {
    // SAFETY: getuid() can't fail and has no side effects.
    let uid = unsafe { libc::getuid() };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        let dir = entry.path();
        let (Ok(status), Ok(cmdline)) = (
            std::fs::read_to_string(dir.join("status")),
            std::fs::read(dir.join("cmdline")),
        ) else {
            continue;
        };
        let parent_comm = status_field(&status, "PPid")
            .and_then(|p| std::fs::read_to_string(format!("/proc/{p}/comm")).ok());
        if is_leftover_makemkv_server(&status, &cmdline, uid, parent_comm.as_deref()) {
            log::info!("ending leftover makemkvcon guiserver (pid {pid})");
            // SAFETY: plain kill(2) on a process of our own user.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
}

fn status_field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    status
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
        .map(str::trim)
}

/// `/proc/<pid>/status` + `cmdline` of a process: our user's `makemkvcon guiserver` whose
/// parent is gone (now pid 1 or a `systemd` service manager).
fn is_leftover_makemkv_server(
    status: &str,
    cmdline: &[u8],
    uid: u32,
    parent_comm: Option<&str>,
) -> bool {
    let ours = status_field(status, "Uid")
        .and_then(|u| u.split_whitespace().next())
        .and_then(|u| u.parse::<u32>().ok())
        == Some(uid);
    let mut args = cmdline.split(|b| *b == 0);
    let program = args.next().unwrap_or_default();
    let is_server = program.rsplit(|b| *b == b'/').next() == Some(b"makemkvcon".as_slice())
        && args.next() == Some(b"guiserver".as_slice());
    let orphaned = status_field(status, "PPid") == Some("1")
        || parent_comm.is_some_and(|c| c.trim() == "systemd");
    ours && is_server && orphaned
}

/// ISO 639-2 has two codes for some languages (terminology / bibliographic), and discs use
/// both. The admin interface stores the terminology code; players get both variants.
const ALTERNATIVE_CODES: [(&str, &str); 19] = [
    ("deu", "ger"),
    ("fra", "fre"),
    ("nld", "dut"),
    ("ces", "cze"),
    ("ell", "gre"),
    ("zho", "chi"),
    ("ron", "rum"),
    ("slk", "slo"),
    ("sqi", "alb"),
    ("hye", "arm"),
    ("eus", "baq"),
    ("mya", "bur"),
    ("kat", "geo"),
    ("isl", "ice"),
    ("mkd", "mac"),
    ("msa", "may"),
    ("fas", "per"),
    ("cym", "wel"),
    ("bod", "tib"),
];

/// `["deu", "eng"]` → `"deu,ger,eng"`.
fn language_list(languages: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for lang in languages {
        out.push(lang);
        let alt = ALTERNATIVE_CODES
            .iter()
            .find_map(|&(t, b)| (lang == t).then_some(b).or((lang == b).then_some(t)));
        if let Some(alt) = alt
            && !languages.iter().any(|l| l == alt)
        {
            out.push(alt);
        }
    }
    out.join(",")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    /// (b) Play the main movie directly.
    MainMovie,
    /// (c) Start the disc regularly, with its menus.
    DiscMenu,
}

/// Options for starting playback.
#[derive(Debug, Clone, Default)]
pub struct MovieOptions<'a> {
    /// Start position in seconds (resume; main movie only).
    pub start_secs: Option<f64>,
    /// mpv JSON IPC socket, used to track the playback position (main movie only).
    pub ipc_socket: Option<&'a Path>,
    /// Preferred audio languages (ISO 639-2), most preferred first.
    pub audio_languages: &'a [String],
    /// Preferred subtitle languages; empty means no subtitles.
    pub subtitle_languages: &'a [String],
    /// Our cache dir: players put screenshots etc. there instead of next to the media.
    pub cache_dir: Option<&'a Path>,
    /// Tracks chosen in the start options (`None`: by the languages above).
    pub audio_track: Option<crate::tracks::Pick>,
    pub subtitle_track: Option<crate::tracks::Pick>,
}

/// Build the player command for a mode. `info` comes from the MakeMKV scan; without it,
/// the main movie falls back to mpv's "longest title" choice.
pub fn command(
    mode: PlayMode,
    device: &Path,
    info: Option<&DiscInfo>,
    movie: &MovieOptions,
) -> Command {
    let mut cmd = match mode {
        PlayMode::MainMovie => {
            let target = info
                .and_then(DiscInfo::main_title)
                .and_then(|t| t.playlist())
                .map(|n| format!("bd://mpls/{n}"))
                .unwrap_or_else(|| "bd://longest".into());
            let mut cmd = mpv_movie(movie);
            cmd.arg(format!("--bluray-device={}", device.display()))
                .arg(target);
            cmd
        }
        PlayMode::DiscMenu => {
            let mut cmd = Command::new("vlc");
            cmd.args([
                "--fullscreen",
                "--play-and-exit",
                "--no-video-title-show",
                // No first-run "privacy and network access" dialog.
                "--no-qt-privacy-ask",
                // Deinterlacing always on (not only for streams flagged as interlaced):
                // many discs' menus and extras are interlaced. yadif: good quality, cheap.
                "--deinterlace=1",
                "--deinterlace-mode=yadif",
            ])
            // Esc closes the player (VLC allows one key per action). The volume keys change
            // the system volume (`volume`), so VLC's own volume keeps only its Ctrl/m keys.
            .args([
                "--key-quit=Esc",
                "--key-leave-fullscreen=Ctrl+Alt+Shift+F12",
                "--key-vol-up=Ctrl+Up",
                "--key-vol-down=Ctrl+Down",
                "--key-vol-mute=m",
            ])
            // Decode the audio instead of passing Dolby/DTS through to the TV or receiver:
            // on HDMI that failed ("digital pass-through stream connection failure"), and
            // the system volume only works on decoded sound.
            .arg("--no-spdif")
            // No hardware decoding or its probe: on Wayland, VLC's probe crashed inside
            // libva-wayland. A Blu-ray is no work for the processor.
            .args(["--avcodec-hw=none", "--glconv=none"]);
            if let Some(dir) = movie.cache_dir {
                cmd.arg(format!(
                    "--snapshot-path={}",
                    dir.join("screenshots").display()
                ));
            }
            if !movie.audio_languages.is_empty() {
                cmd.arg(format!(
                    "--audio-language={}",
                    language_list(movie.audio_languages)
                ));
            }
            if !movie.subtitle_languages.is_empty() {
                cmd.arg(format!(
                    "--sub-language={}",
                    language_list(movie.subtitle_languages)
                ));
            }
            cmd.arg(format!("bluray://{}", device.display()));
            cmd
        }
    };
    cmd.env("LIBAACS_PATH", "libmmbd")
        .env("LIBBDPLUS_PATH", "libmmbd")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videos_play_with_the_role_of_music() {
        let cmd = video_file_command(Path::new("/m/a.mkv"), &MovieOptions::default());
        let env: Vec<_> = cmd.get_envs().collect();
        assert!(env.contains(&(
            std::ffi::OsStr::new("PIPEWIRE_PROPS"),
            Some(std::ffi::OsStr::new(MPV_PIPEWIRE_PROPS))
        )));
        assert!(MPV_PIPEWIRE_PROPS.contains("media.role = \"Music\""));
    }

    #[test]
    fn emulators_are_asked_to_quit_on_their_input() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read line; [ \"$line\" = QUIT ] && exit 7"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(ask_to_stop(&mut child));
        assert_eq!(child.wait().unwrap().code(), Some(7));
        let mut deaf = Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        assert!(!ask_to_stop(&mut deaf), "other players get a signal");
        deaf.kill().unwrap();
        deaf.wait().unwrap();
    }

    fn program(command: &str, args: &[&str]) -> crate::config::ProgramSettings {
        crate::config::ProgramSettings {
            id: "p".into(),
            name: "P".into(),
            command: command.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            working_dir: None,
            icon: Default::default(),
            image: None,
        }
    }

    #[test]
    fn programs_start_as_registered_without_a_shell() {
        let mut p = program("/opt/my game/run", &["$(reboot)", "a b; c"]);
        p.working_dir = Some("/opt/my game".into());
        let cmd = program_command_via(&p, None, [1920, 1080]);
        assert_eq!(cmd.get_program(), "/opt/my game/run");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["$(reboot)", "a b; c"]);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/opt/my game")));

        // In the kiosk: through our own X server, the program and arguments unchanged.
        let cmd = program_command_via(&p, Some("/opt/curator/bin/curator".into()), [3840, 2160]);
        assert_eq!(cmd.get_program(), "/opt/curator/bin/curator");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                crate::x11::SESSION_FLAG,
                "3840x2160",
                "--",
                "/opt/my game/run",
                "$(reboot)",
                "a b; c"
            ]
        );
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/opt/my game")));
    }

    #[test]
    fn stopping_a_script_ends_the_program_it_started() {
        let file = std::env::temp_dir().join(format!("curator-group-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let script = "sleep 60 & echo $! > \"$0\".tmp; mv \"$0\".tmp \"$0\"; wait";
        let mut child = program_command_via(
            &program("/bin/sh", &["-c", script, file.to_str().unwrap()]),
            None,
            [1920, 1080],
        )
        .spawn()
        .unwrap();
        let mut grandchild = String::new();
        for _ in 0..200 {
            grandchild = std::fs::read_to_string(&file).unwrap_or_default();
            if !grandchild.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&file);
        let proc_dir = format!("/proc/{}", grandchild.trim());
        assert!(Path::new(&proc_dir).exists(), "the script started it");
        assert!(signal_group(child.id(), libc::SIGTERM));
        child.wait().unwrap();
        end_group(child.id());
        let gone = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            std::fs::read_to_string(format!("{proc_dir}/stat"))
                .map_or(true, |stat| stat.contains(") Z "))
        });
        assert!(gone, "the program the script started has ended too");
    }

    #[test]
    fn a_process_without_its_own_group_is_not_signalled_as_one() {
        let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        assert!(!signal_group(child.id(), 0));
        child.kill().unwrap();
        child.wait().unwrap();
    }
    use crate::makemkv::parse_robot_output;

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn home_script_quits_with_the_go_home_code() {
        let quit = format!(r#"mp.commandv("quit", "{EXIT_GO_HOME}")"#);
        assert!(MPV_HOME_SCRIPT.contains(&quit));
        assert!(MPV_HOME_SCRIPT.contains(r#""HOMEPAGE""#));
        let a = args(&video_file_command(
            Path::new("/m/a.mkv"),
            &MovieOptions {
                cache_dir: Some(Path::new("/c")),
                ..Default::default()
            },
        ));
        assert!(a.contains(&"--script=/c/curator-home.lua".to_string()));
    }

    #[test]
    fn mpv_console_is_disabled() {
        // The console's `run` command could start any program (kiosk escape).
        for key in ["`", ":"] {
            assert!(MPV_INPUT_CONF.lines().any(|l| l == format!("{key} ignore")));
        }
    }

    #[test]
    fn main_movie_uses_detected_playlist() {
        let info = parse_robot_output("TINFO:0,9,0,\"1:40:00\"\nTINFO:0,16,0,\"00800.mpls\"\n");
        let cmd = command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            Some(&info),
            &MovieOptions::default(),
        );
        assert_eq!(cmd.get_program(), "mpv");
        let a = args(&cmd);
        assert!(a.contains(&"--bluray-device=/dev/sr0".to_string()));
        assert_eq!(a.last().unwrap(), "bd://mpls/800");
    }

    #[test]
    fn main_movie_without_scan_falls_back_to_longest() {
        let cmd = command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            None,
            &MovieOptions::default(),
        );
        assert_eq!(args(&cmd).last().unwrap(), "bd://longest");
    }

    #[test]
    fn main_movie_resume_and_ipc() {
        let socket = Path::new("/run/user/1000/curator-mpv.sock");
        let cmd = command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            None,
            &MovieOptions {
                start_secs: Some(2533.0),
                ipc_socket: Some(socket),
                ..Default::default()
            },
        );
        let a = args(&cmd);
        assert!(a.contains(&"--start=2533.0".to_string()));
        assert!(a.contains(&"--input-ipc-server=/run/user/1000/curator-mpv.sock".to_string()));
        assert_eq!(a.last().unwrap(), "bd://longest");
    }

    #[test]
    fn languages_are_passed_to_both_players() {
        let audio = vec!["deu".to_string(), "eng".to_string()];
        let subs = vec!["deu".to_string()];
        let options = MovieOptions {
            audio_languages: &audio,
            subtitle_languages: &subs,
            ..Default::default()
        };
        let mpv = args(&command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            None,
            &options,
        ));
        assert!(mpv.contains(&"--alang=deu,ger,eng".to_string()));
        assert!(mpv.contains(&"--slang=deu,ger".to_string()));
        let vlc = args(&command(
            PlayMode::DiscMenu,
            Path::new("/dev/sr0"),
            None,
            &options,
        ));
        assert!(vlc.contains(&"--audio-language=deu,ger,eng".to_string()));
        assert!(vlc.contains(&"--deinterlace=1".to_string()));
        assert!(vlc.contains(&"--deinterlace-mode=yadif".to_string()));
        assert!(vlc.contains(&"--sub-language=deu,ger".to_string()));
        assert_eq!(vlc.last().unwrap(), "bluray:///dev/sr0");
        // No preference: no language options at all.
        let plain = args(&command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            None,
            &MovieOptions::default(),
        ));
        assert!(
            !plain
                .iter()
                .any(|a| a.starts_with("--alang") || a.starts_with("--slang"))
        );
    }

    #[test]
    fn language_lists_include_alternative_codes() {
        let l = |v: &[&str]| language_list(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(l(&["deu", "eng"]), "deu,ger,eng");
        assert_eq!(l(&["fre"]), "fre,fra");
        assert_eq!(l(&["deu", "ger"]), "deu,ger"); // no duplicates
        assert_eq!(l(&[]), "");
    }

    #[test]
    fn players_write_only_into_our_cache() {
        let cache = Path::new("/home/u/.cache/curator/player");
        let options = MovieOptions {
            cache_dir: Some(cache),
            ..Default::default()
        };
        let mpv = args(&command(
            PlayMode::MainMovie,
            Path::new("/dev/sr0"),
            None,
            &options,
        ));
        assert!(mpv.contains(&format!("--screenshot-dir={}/screenshots", cache.display())));
        assert!(mpv.contains(&"--no-save-position-on-quit".to_string()));
        let vlc = args(&command(
            PlayMode::DiscMenu,
            Path::new("/dev/sr0"),
            None,
            &options,
        ));
        assert!(vlc.contains(&format!("--snapshot-path={}/screenshots", cache.display())));
    }

    #[test]
    fn video_files_use_the_movie_setup() {
        let langs = vec!["deu".to_string()];
        let options = MovieOptions {
            start_secs: Some(90.0),
            ipc_socket: Some(Path::new("/run/s.sock")),
            audio_languages: &langs,
            cache_dir: Some(Path::new("/c")),
            ..Default::default()
        };
        let a = args(&video_file_command(Path::new("/m/-weird.mkv"), &options));
        for expected in [
            "--input-conf=/c/mpv-input.conf",
            "--fullscreen",
            "--start=90.0",
            "--input-ipc-server=/run/s.sock",
            "--alang=deu,ger",
            "--screenshot-dir=/c/screenshots",
            "--cursor-autohide=always",
        ] {
            assert!(a.contains(&expected.to_string()), "{expected}");
        }
        assert_eq!(&a[a.len() - 2..], ["--", "/m/-weird.mkv"]);
    }

    #[test]
    fn music_plays_without_window_from_the_chosen_track() {
        let files: Vec<PathBuf> = ["/m/1.mp3", "/m/2.mp3", "/m/3.mp3"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let cmd = audio_command(&files, 1, Path::new("/run/a.sock"), None).unwrap();
        let a = args(&cmd);
        assert!(a.contains(&"--no-video".to_string()));
        assert!(a.contains(&"--force-window=no".to_string()));
        assert!(a.contains(&"--input-ipc-server=/run/a.sock".to_string()));
        let dashdash = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(&a[dashdash + 1..], ["/m/2.mp3", "/m/3.mp3"]);
        assert!(audio_command(&files, 3, Path::new("/run/a.sock"), None).is_none());
    }

    #[test]
    fn chosen_tracks_are_passed_on() {
        use crate::tracks::Pick;
        let options = MovieOptions {
            audio_track: Some(Pick::Track(2)),
            subtitle_track: Some(Pick::Off),
            ..Default::default()
        };
        let a = args(&video_file_command(Path::new("/m/a.mkv"), &options));
        assert!(a.contains(&"--aid=2".to_string()));
        assert!(a.contains(&"--sid=no".to_string()));
        let plain = args(&video_file_command(
            Path::new("/m/a.mkv"),
            &MovieOptions::default(),
        ));
        assert!(
            !plain
                .iter()
                .any(|x| x.starts_with("--aid") || x.starts_with("--sid"))
        );
    }

    #[test]
    fn track_probe_reads_only() {
        let langs = vec!["deu".to_string()];
        let cmd = probe_tracks_command(
            Path::new("/m/-film.mkv"),
            Path::new("/c/curator-tracks.lua"),
            &langs,
            &langs,
            Path::new("/c"),
        );
        let a = args(&cmd);
        for expected in [
            "--vo=null",
            "--ao=null",
            "--pause",
            "--load-scripts=no",
            "--script=/c/curator-tracks.lua",
            "--no-save-position-on-quit",
            "--watch-later-dir=/c/watch_later",
            "--alang=deu,ger",
            "--slang=deu,ger",
        ] {
            assert!(a.contains(&expected.to_string()), "{expected}");
        }
        assert_eq!(&a[a.len() - 2..], ["--", "/m/-film.mkv"]);
    }

    #[test]
    fn finds_leftover_makemkv_servers_only() {
        let status = |uid: u32, ppid: u32| {
            format!("Name:\tmakemkvcon\nPPid:\t{ppid}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n")
        };
        let server = b"/usr/local/bin/makemkvcon\0guiserver\0A0001+std\0".as_slice();
        assert!(is_leftover_makemkv_server(
            &status(1003, 1),
            server,
            1003,
            Some("systemd\n")
        ));
        // Reparented to the user's service manager.
        assert!(is_leftover_makemkv_server(
            &status(1003, 1669),
            server,
            1003,
            Some("systemd\n")
        ));
        // Its player still runs.
        assert!(!is_leftover_makemkv_server(
            &status(1003, 13984),
            server,
            1003,
            Some("vlc\n")
        ));
        // Another user's.
        assert!(!is_leftover_makemkv_server(
            &status(1000, 1),
            server,
            1003,
            None
        ));
        // Not a guiserver (e.g. our own disc scan).
        let scan = b"makemkvcon\0-r\0info\0dev:/dev/sr0\0".as_slice();
        assert!(!is_leftover_makemkv_server(
            &status(1003, 1),
            scan,
            1003,
            None
        ));
        assert!(!is_leftover_makemkv_server(
            &status(1003, 1),
            b"/tmp/makemkvcon-evil\0guiserver\0",
            1003,
            None
        ));
    }

    #[test]
    fn game_music_mpv() {
        assert!(game_music_command(&[], None).is_none());
        let files = [PathBuf::from("/c/music/a.wav")];
        let a = args(&game_music_command(&files, Some(Path::new("/c"))).unwrap());
        for arg in [
            "--no-video",
            "--force-window=no",
            "--shuffle",
            "--loop-playlist=inf",
        ] {
            assert!(a.contains(&arg.to_string()), "{arg}");
        }
        assert_eq!(&a[a.len() - 2..], ["--", "/c/music/a.wav"]);
    }

    #[test]
    fn screensaver_mpv() {
        assert!(screensaver_command(&[], None).is_none());
        let files = [PathBuf::from("/c/aerial/A.1080p_h264.mov")];
        let a = args(&screensaver_command(&files, Some(Path::new("/c"))).unwrap());
        for arg in [
            "--no-audio",
            "--shuffle",
            "--loop-playlist=inf",
            "--no-input-default-bindings",
            "--input-conf=/c/mpv-screensaver-input.conf",
            "--screenshot-dir=/c/screenshots",
        ] {
            assert!(a.contains(&arg.to_string()), "{arg}");
        }
        assert_eq!(&a[a.len() - 2..], ["--", "/c/aerial/A.1080p_h264.mov"]);
        // Every common key, button and click ends it; nothing else is bound.
        for key in [
            "ANY_UNICODE",
            "ENTER",
            "ESC",
            "UP",
            "MBTN_LEFT",
            "MBTN_RIGHT",
            "HOMEPAGE",
        ] {
            assert!(
                MPV_SAVER_INPUT_CONF
                    .lines()
                    .any(|l| l == format!("{key} quit"))
            );
        }
        assert!(MPV_SAVER_INPUT_CONF.lines().all(|l| l.ends_with(" quit")));
    }

    #[test]
    fn players_leave_the_volume_keys_to_the_system_volume() {
        for key in ["VOLUME_UP", "VOLUME_DOWN", "MUTE"] {
            assert!(MPV_INPUT_CONF.lines().any(|l| l == format!("{key} ignore")));
        }
        let vlc = args(&command(
            PlayMode::DiscMenu,
            Path::new("/dev/sr0"),
            None,
            &MovieOptions::default(),
        ));
        for arg in [
            "--key-vol-up=Ctrl+Up",
            "--key-vol-down=Ctrl+Down",
            "--key-vol-mute=m",
        ] {
            assert!(vlc.contains(&arg.to_string()), "{arg}");
        }
    }

    #[test]
    fn disc_menu_uses_vlc_with_libmmbd() {
        let cmd = command(
            PlayMode::DiscMenu,
            Path::new("/dev/sr1"),
            None,
            &MovieOptions::default(),
        );
        assert_eq!(cmd.get_program(), "vlc");
        assert_eq!(args(&cmd).last().unwrap(), "bluray:///dev/sr1");
        assert!(args(&cmd).iter().any(|a| a == "--glconv=none"));
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("LIBAACS_PATH".as_ref(), Some("libmmbd".as_ref()))));
    }
}
