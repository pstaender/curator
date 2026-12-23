//! The home screen ("front row"): rows of large tiles, controlled with keyboard/remote or mouse.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::audio::AudioPlayer;
use crate::broadcast::{Channel, Kind as ChannelKind};
use crate::config::{FolderSettings, View};
use crate::control::SharedConfig;
use crate::control::UiRequest;
use crate::disc::{self, DriveReport, DriveState, MediaKind};
use crate::gamepad::{PadNav, Pads};
use crate::library::{self, Entry, EntryKind, Filter};
use crate::limits::{self, Status};
use crate::lock::{LockAction, LockInfo, LockView, Nav, Purpose};
use crate::long_press::Outcome;
use crate::makemkv::{self, DiscInfo, ScanProgress};
use crate::mpris::{MediaCommand, Mpris, Status as PlayStatus};
use crate::pictures::{self, Picture};
use crate::player::{self, MovieOptions, PlayMode};
use crate::pong::{PongAction, PongInput, PongState, PongView};
use crate::recent;
use crate::remote::{self, Action, Calibration, RemoteMap};
use crate::stats::{Activity, Category};
use crate::tr;
use crate::usage::SharedTracker;
use crate::volume::{self, Volume, VolumeCommand};
use crate::{cover, resume, sites, store};
use crate::{inhibit, screensaver, theme};

/// How long the remote's home button must be held to go to the home screen.
const HOME_HOLD: Duration = Duration::from_secs(3);
/// `ui` hasn't run for this long while something else is in front: our window is covered.
const COVERED_AFTER: Duration = Duration::from_millis(500);

/// See `App::just_opened`.
const JUST_OPENED: Duration = Duration::from_millis(350);

/// A PIN entered to switch the home screen also counts for a lock found on the new one
/// within this time (see `App::pin_switched`).
const PIN_SWITCH_CARRIES: Duration = Duration::from_secs(10);
/// Tile text: fixed sizes (never shrunk to fit; long text gets "…" instead), and their
/// distance from the tile's bottom edge.
const TILE_TITLE_FONT: f32 = 32.0;
const TILE_SUBTITLE_FONT: f32 = 24.0;
const TILE_TITLE_Y: f32 = 122.0;
const TILE_SUBTITLE_Y: f32 = 76.0;

/// Opacity of tiles that can't be used right now.
const UNAVAILABLE_ALPHA: f32 = 0.35;

enum ScanState {
    Running {
        progress: Option<ScanProgress>,
        phase_started: Instant,
    },
    Done(DiscInfo),
    Failed,
}

impl ScanState {
    fn running() -> Self {
        ScanState::Running {
            progress: None,
            phase_started: Instant::now(),
        }
    }

    /// Text and estimated overall progress (0–1) while a scan is running.
    fn progress(&self) -> Option<(&'static str, f32)> {
        match self {
            ScanState::Running {
                progress: Some(p),
                phase_started,
            } => Some((p.phase.label(), p.estimate(phase_started.elapsed()))),
            ScanState::Running { progress: None, .. } => Some((tr!("Reading disc"), 0.0)),
            _ => None,
        }
    }
}

enum ScanEvent {
    Progress(String, ScanProgress),
    Done(String, Result<DiscInfo, String>),
}

enum Screen {
    /// Learning the remote's buttons (started from the admin panel).
    Calibrate(Box<CalibrateView>),
    PadSetup(Box<PadSetupView>),
    Home,
    /// Asking how to start the Blu-ray.
    Choose {
        selected: usize,
        /// Where the movie was stopped last time, if it can be resumed.
        resume: Option<f64>,
    },
    Ejecting,
    /// Browsing a configured folder.
    Browse(Browse),
    /// Built-in picture viewer.
    Picture(PictureView),
    /// Built-in music player.
    Music(MusicView),
    /// A radio station (the music player's sound, our own screen).
    Radio(Box<RadioView>),
    /// A video's start options: resume or start over (played before), and after a long
    /// press also its subtitles and audio track.
    VideoChoose(Box<VideoMenu>),
    /// An emulator game's start options (long press): continue or restart.
    EmulatorChoose {
        emulator: Box<crate::config::EmulatorSettings>,
        selected: usize,
        /// There is something to continue (a save state, the DOS copy with its saves).
        can_continue: bool,
    },
    Playing {
        child: Child,
        started: Instant,
        /// Where to return when the player exits (`None`: home screen).
        back: Option<Browse>,
        /// What is playing (for the error hint).
        kind: PlayKind,
        /// When the user asked to stop it (Esc / back): SIGTERM sent, SIGKILL after 2 s.
        stopping: Option<Instant>,
    },
    Message {
        text: String,
        back: Option<Browse>,
    },
    /// A DOS game's private copy is being made; then DOSBox starts.
    PreparingEmulator {
        job: Receiver<Result<crate::emulator::Prepared, String>>,
        emulator: Box<crate::config::EmulatorSettings>,
        /// "Restart game": without the save state.
        fresh: bool,
    },
    /// The built-in Ping Pong game ("Games" row).
    Pong(Box<PongView>),
    /// Brick Breaker ("Games" row).
    Bricks(Box<crate::bricks::BricksView>),
    /// Block Stacker ("Games" row).
    Blocks(Box<crate::blocks::BlocksView>),
    /// Star Dodger ("Games" row).
    Dodger(Box<crate::dodger::DodgerView>),
    /// "Exit the media center?" (exit button / Ctrl+Q).
    ConfirmExit {
        selected: usize,
    },
    /// Choosing another home screen (asks for the PIN, if one is set).
    SwitchHome {
        selected: usize,
    },
    /// Searching the folders' file and folder names (`search.rs`).
    Search(Box<SearchView>),
    /// The starred files (`favorites.rs`), from the "Favorites" tile.
    Favorites(Box<FavoritesView>),
    /// A music file's or picture's start options (long press): favorite, slideshow.
    FileMenu(Box<FileMenu>),
}

/// The round buttons at the top right of the home screen ("up" from the top row).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TopButton {
    /// Search (only when switched on for the home screen).
    Search,
    /// AirPlay on / off (only with UxPlay installed).
    AirPlay,
    /// Switch the home screen (only with more than one).
    Screens,
    Exit,
    Lock,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlayKind {
    Disc,
    File,
    /// A TV channel (mpv, switching channels itself: `broadcast::tv_script`).
    Tv,
    Website,
    Program,
}

impl PlayKind {
    /// Played by one of our media players (not a website or program window).
    fn is_media(self) -> bool {
        matches!(self, PlayKind::Disc | PlayKind::File | PlayKind::Tv)
    }
}

/// The rows of the home screen (only rows with content are shown, except discs).
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Discs = 0,
    Folders = 1,
    Websites = 2,
    Games = 3,
    Programs = 4,
    Emulators = 5,
    Tv = 6,
    Radio = 7,
}

fn message(text: impl Into<String>) -> Screen {
    Screen::Message {
        text: text.into(),
        back: None,
    }
}

/// State of the folder browser.
#[derive(Clone)]
struct Browse {
    folder_id: String,
    /// Folder names below the configured folder.
    sub: Vec<String>,
    entries: Vec<Entry>,
    /// Only on the folder's first page: the last played files, after `entries`.
    recent: Vec<RecentEntry>,
    /// Index into `entries`, then `recent`.
    selected: usize,
    error: Option<String>,
    /// Opened from the search or the favorites: back returns there.
    origin: Option<Origin>,
    /// Starred files of this folder (subfolders, name), for the ★ on their rows.
    starred: std::collections::HashSet<(Vec<String>, String)>,
}

/// Where a folder page was opened from (instead of the home screen).
#[derive(Clone)]
enum Origin {
    Search(Box<SearchView>),
    Favorites(Box<FavoritesView>),
}

impl Origin {
    fn screen(self) -> Screen {
        match self {
            Origin::Search(view) => Screen::Search(view),
            Origin::Favorites(mut view) => {
                view.items = None; // read again: something may have been (un)starred
                Screen::Favorites(view)
            }
        }
    }
}

/// A recently played file, checked again when the folder page opens.
#[derive(Clone)]
struct RecentEntry {
    /// Its folder below the configured folder.
    sub: Vec<String>,
    entry: Entry,
}

/// Which wallpaper is wanted: file, blur and the screen size in pixels.
#[derive(Clone, PartialEq)]
struct WallpaperKey {
    file: String,
    blur: u32,
    size: [u32; 2],
}

type WallpaperJob = Receiver<Result<crate::wallpaper::Wallpaper, String>>;

/// The wallpaper's textures (background, glass), and the one being made.
#[derive(Default)]
struct WallpaperState {
    shown: Option<(WallpaperKey, egui::TextureHandle, egui::TextureHandle)>,
    /// Asked for last (also when that failed: no retry until something changes).
    wanted: Option<WallpaperKey>,
    job: Option<WallpaperJob>,
}

/// What a long press is on (see `long_press`).
#[derive(Clone, PartialEq)]
enum HoldTarget {
    /// The selected entry of the folder browser (a file).
    Entry(usize),
    /// A row of the favorites screen.
    Favorite(usize),
    /// A tile of the home screen (row, column; an emulator game).
    Tile(usize, usize),
}

/// The start options of a video (`Screen::VideoChoose`).
struct VideoMenu {
    back: Browse,
    entry: Entry,
    /// Where it was stopped last time (resume).
    position: Option<f64>,
    selected: usize,
    /// Long press: the subtitles and audio tracks to choose from.
    tracks: Option<TrackChoice>,
}

struct TrackChoice {
    /// While mpv reads the tracks.
    probe: Option<Receiver<Result<crate::tracks::Probe, String>>>,
    list: Vec<crate::tracks::Track>,
    /// The video's length (seconds), for "watch to the end".
    duration: Option<f64>,
    /// Chosen here (`None`: the one mpv picks by the preferred languages).
    audio: Option<crate::tracks::Pick>,
    subtitle: Option<crate::tracks::Pick>,
    /// The list of subtitles or audio tracks is open (with its selection).
    picking: Option<(crate::tracks::TrackKind, usize)>,
}

/// The rows of a video's start options.
#[derive(Clone, Copy, PartialEq)]
enum VideoItem {
    Resume(f64),
    Beginning,
    Play,
    Subtitles,
    Audio,
    /// Allow it to the end (PIN), then lock.
    WatchToEnd,
    Reading,
    /// Star / unstar it.
    Favorite,
    Back,
}

fn video_items(position: Option<f64>, tracks: Option<&TrackChoice>) -> Vec<VideoItem> {
    use crate::tracks::{TrackKind, of_kind};
    let mut items = match position {
        Some(p) => vec![VideoItem::Resume(p), VideoItem::Beginning],
        None => vec![VideoItem::Play],
    };
    if let Some(t) = tracks {
        if t.probe.is_some() {
            items.push(VideoItem::Reading);
        } else {
            // Subtitles whenever there are any (also to switch them off); audio only with a
            // choice.
            if !of_kind(&t.list, TrackKind::Subtitle).is_empty() {
                items.push(VideoItem::Subtitles);
            }
            if of_kind(&t.list, TrackKind::Audio).len() > 1 {
                items.push(VideoItem::Audio);
            }
            // Only with a known length: it decides how long the video is allowed.
            if t.duration.is_some() {
                items.push(VideoItem::WatchToEnd);
            }
        }
    }
    items.push(VideoItem::Favorite);
    items.push(VideoItem::Back);
    items
}

impl TrackChoice {
    /// The track that will play: the chosen one, else mpv's own choice.
    fn current(&self, kind: crate::tracks::TrackKind) -> Option<&crate::tracks::Track> {
        use crate::tracks::{Pick, TrackKind};
        let pick = match kind {
            TrackKind::Audio => self.audio,
            TrackKind::Subtitle => self.subtitle,
        };
        let of_kind = crate::tracks::of_kind(&self.list, kind);
        match pick {
            Some(Pick::Off) => None,
            Some(Pick::Track(id)) => of_kind.into_iter().find(|t| t.id == id),
            None => of_kind.into_iter().find(|t| t.selected),
        }
    }

    /// The picks of the list: subtitles start with "off".
    fn options(&self, kind: crate::tracks::TrackKind) -> Vec<crate::tracks::Pick> {
        use crate::tracks::{Pick, TrackKind};
        let off = (kind == TrackKind::Subtitle).then_some(Pick::Off);
        off.into_iter()
            .chain(
                crate::tracks::of_kind(&self.list, kind)
                    .into_iter()
                    .map(|t| Pick::Track(t.id)),
            )
            .collect()
    }

    fn current_pick(&self, kind: crate::tracks::TrackKind) -> crate::tracks::Pick {
        self.current(kind).map_or(crate::tracks::Pick::Off, |t| {
            crate::tracks::Pick::Track(t.id)
        })
    }
}

/// Should files played from this folder be listed under "Recently played"?
fn remembers_files(config: &View, folder_id: &str) -> bool {
    config
        .folders
        .iter()
        .find(|f| f.id == folder_id)
        .is_none_or(|f| f.remember_recent)
}

/// The last played files of a folder that still exist and are still allowed.
fn recent_entries(folder: &FolderSettings) -> Vec<RecentEntry> {
    let root = PathBuf::from(&folder.path);
    let filter = Filter::from(folder);
    recent::Recent::load()
        .items(&folder.id)
        .iter()
        .filter_map(|item| {
            let entry = library::file_entry(&root, &item.sub, &item.name, &filter)?;
            matches!(entry.kind, EntryKind::Video | EntryKind::Audio).then(|| RecentEntry {
                sub: item.sub.clone(),
                entry,
            })
        })
        .take(recent::SHOWN)
        .collect()
}

impl Browse {
    /// Read a directory (read-only). `select` picks an entry by name, e.g. the folder we
    /// just came back from.
    fn open(folder: &FolderSettings, sub: Vec<String>, select: Option<&str>) -> Self {
        let root = PathBuf::from(&folder.path);
        let (entries, error) = match library::list(&root, &sub, &Filter::from(folder)) {
            Ok(entries) => (entries, None),
            Err(e) => {
                log::warn!("cannot list folder {}: {e}", folder.id);
                (Vec::new(), Some(e))
            }
        };
        let selected = select
            .and_then(|name| entries.iter().position(|e| e.name == name))
            .unwrap_or(0);
        let recent = if sub.is_empty() && error.is_none() && folder.remember_recent {
            recent_entries(folder)
        } else {
            Vec::new()
        };
        Self {
            folder_id: folder.id.clone(),
            sub,
            entries,
            recent,
            selected,
            error,
            origin: None,
            starred: starred_in(&folder.id),
        }
    }

    fn is_starred(&self, sub: &[String], name: &str) -> bool {
        self.starred.contains(&(sub.to_vec(), name.to_owned()))
    }

    /// Star or unstar a file of this folder page (`sub`: its folder); returns whether it is
    /// starred now.
    fn toggle_star(&mut self, sub: &[String], entry: &Entry) -> bool {
        let Some(kind) = crate::favorites::Kind::of(entry.kind) else {
            return false;
        };
        let starred = crate::favorites::toggle(&self.folder_id, sub, &entry.name, kind);
        self.starred = starred_in(&self.folder_id);
        starred
    }
}

/// The favorites screen: filters (kind, folder) and the starred files, last opened first.
#[derive(Clone)]
struct FavoritesView {
    kind: Option<crate::favorites::Kind>,
    /// A folder id.
    folder: Option<String>,
    focus: FavoritesFocus,
    /// First row shown (scrolling).
    first: usize,
    /// The list for the filters, checked like the folder browser's (`None`: read again).
    items: Option<Vec<FavoriteRow>>,
    /// The folders that have favorites (id, name), for the folder filter.
    folders: Vec<(String, String)>,
}

#[derive(Clone)]
struct FavoriteRow {
    item: crate::favorites::Item,
    entry: Entry,
    folder_name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FavoritesFocus {
    Kind,
    Folder,
    Item(usize),
}

impl FavoritesView {
    fn new() -> Self {
        Self {
            kind: None,
            folder: None,
            focus: FavoritesFocus::Item(0),
            first: 0,
            items: None,
            folders: Vec::new(),
        }
    }
}

/// The kind filter's values, in the order OK steps through them.
const FAVORITE_KINDS: [Option<crate::favorites::Kind>; 4] = [
    None,
    Some(crate::favorites::Kind::Video),
    Some(crate::favorites::Kind::Audio),
    Some(crate::favorites::Kind::Image),
];

/// A music file's or picture's start options (`Screen::FileMenu`).
struct FileMenu {
    back: Browse,
    entry: Entry,
    selected: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileItem {
    Open,
    Slideshow,
    Favorite,
    Back,
}

fn file_items(kind: EntryKind) -> Vec<FileItem> {
    match kind {
        EntryKind::Image => vec![
            FileItem::Open,
            FileItem::Slideshow,
            FileItem::Favorite,
            FileItem::Back,
        ],
        _ => vec![FileItem::Open, FileItem::Favorite, FileItem::Back],
    }
}

/// "Add to favorites" / "Remove from favorites".
fn favorite_item(starred: bool) -> MenuItem {
    if starred {
        MenuItem::new(tr!("Remove from favorites"), tr!("Starred ★"))
    } else {
        MenuItem::new(
            tr!("Add to favorites"),
            tr!("Shows it under Favorites on the home screen"),
        )
    }
}

/// The starred files of a configured folder.
fn starred_in(folder_id: &str) -> std::collections::HashSet<(Vec<String>, String)> {
    crate::favorites::Favorites::load()
        .items
        .into_iter()
        .filter(|i| i.folder == folder_id)
        .map(|i| (i.sub, i.name))
        .collect()
}

/// The search screen: what is typed, the on-screen keyboard (for remotes and gamepads; a
/// keyboard types directly) and the found files and folders.
#[derive(Clone)]
struct SearchView {
    query: String,
    focus: SearchFocus,
    hits: Vec<crate::search::Hit>,
    /// The query and index generation `hits` belong to.
    searched: Option<(String, u64)>,
    /// First result shown (scrolling).
    first: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchFocus {
    /// Row and column of the on-screen keyboard.
    Key(usize, usize),
    Hit(usize),
}

/// A key of the on-screen keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyCap {
    Char(char),
    Space,
    Delete,
    Clear,
}

const KEYBOARD_COLUMNS: usize = 7;
const KEYBOARD_CHARS: &str = "abcdefghijklmnopqrstuvwxyzäöüß1234567890";
/// The last row: space, delete, clear with their widths in columns.
const KEYBOARD_LAST_ROW: [(KeyCap, usize); 3] =
    [(KeyCap::Space, 3), (KeyCap::Delete, 2), (KeyCap::Clear, 2)];
const MAX_QUERY_CHARS: usize = 60;

/// The keyboard's rows: characters 7 per row, then the last row.
fn keyboard_rows() -> Vec<Vec<(KeyCap, usize)>> {
    let chars: Vec<char> = KEYBOARD_CHARS.chars().collect();
    let mut rows: Vec<Vec<(KeyCap, usize)>> = chars
        .chunks(KEYBOARD_COLUMNS)
        .map(|row| row.iter().map(|c| (KeyCap::Char(*c), 1)).collect())
        .collect();
    rows.push(KEYBOARD_LAST_ROW.to_vec());
    rows
}

/// Moving up/down between rows keeps the column (by position, the last row has wide keys).
fn key_column_to(rows: &[Vec<(KeyCap, usize)>], from: (usize, usize), to_row: usize) -> usize {
    let start: usize = rows[from.0][..from.1].iter().map(|(_, w)| w).sum();
    let mut x = 0;
    for (i, (_, w)) in rows[to_row].iter().enumerate() {
        if start < x + w {
            return i;
        }
        x += w;
    }
    rows[to_row].len() - 1
}

impl SearchView {
    fn new() -> Self {
        Self {
            query: String::new(),
            focus: SearchFocus::Key(0, 0),
            hits: Vec::new(),
            searched: None,
            first: 0,
        }
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.query.chars().count() < MAX_QUERY_CHARS {
                self.query.push(c);
            }
        }
    }

    fn press(&mut self, cap: KeyCap) {
        match cap {
            KeyCap::Char(c) => self.type_text(&c.to_string()),
            KeyCap::Space => self.type_text(" "),
            KeyCap::Delete => {
                self.query.pop();
            }
            KeyCap::Clear => self.query.clear(),
        }
    }
}

struct PictureView {
    back: Browse,
    /// The folder's pictures.
    files: Vec<Entry>,
    /// The order they are shown in (indexes into `files`; shuffled in a random slideshow).
    order: Vec<usize>,
    /// Position in `order` of the picture wanted on screen.
    pos: usize,
    /// While a slideshow runs: its settings and whether its timer is paused.
    slideshow: Option<(crate::config::SlideshowSettings, bool)>,
    /// On screen, and the one before it (during a transition).
    current: Option<ShownPicture>,
    previous: Option<ShownPicture>,
    /// The slideshow's next picture, loaded ahead.
    ahead: Option<(usize, egui::TextureHandle)>,
    /// Being loaded (indexes into `files`).
    loading: Vec<usize>,
    /// The wanted picture can't be shown (since then).
    error: Option<(usize, String, Instant)>,
    /// The last step went forward (the vertical slide comes from below) or back.
    forward: bool,
    /// The caption shows until then in a slideshow (always in the plain viewer).
    caption_until: Instant,
}

struct ShownPicture {
    /// Index into `files`.
    index: usize,
    texture: egui::TextureHandle,
    since: Instant,
}

impl PictureView {
    fn new(back: Browse, files: Vec<Entry>, index: usize) -> Self {
        let order = (0..files.len()).collect();
        Self {
            back,
            files,
            order,
            pos: index,
            slideshow: None,
            current: None,
            previous: None,
            ahead: None,
            loading: Vec::new(),
            error: None,
            forward: true,
            caption_until: Instant::now(),
        }
    }

    /// The picture wanted on screen (index into `files`).
    fn wanted(&self) -> usize {
        self.order.get(self.pos).copied().unwrap_or(0)
    }

    /// Start a slideshow from the wanted picture, or go back to the plain viewer.
    fn set_slideshow(&mut self, settings: Option<crate::config::SlideshowSettings>) {
        let wanted = self.wanted();
        match settings {
            Some(settings) => {
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| d.as_nanos() as u64);
                self.order =
                    crate::slideshow::order(self.files.len(), wanted, settings.shuffle, seed);
                self.pos = self.order.iter().position(|&i| i == wanted).unwrap_or(0);
                self.slideshow = Some((settings, false));
            }
            None => {
                self.order = (0..self.files.len()).collect();
                self.pos = wanted;
                self.slideshow = None;
            }
        }
        self.ahead = None;
        self.caption_until = Instant::now() + Duration::from_secs(3);
    }

    /// The slideshow's timer is running (keeps the screensaver away).
    fn running(&self) -> bool {
        self.slideshow
            .as_ref()
            .is_some_and(|(s, paused)| s.interval_secs > 0 && !paused)
    }

    /// One picture on or back; `false` at the end (or start) without "endless".
    fn step(&mut self, forward: bool) -> bool {
        let endless = self.slideshow.as_ref().is_some_and(|(s, _)| s.endless);
        match crate::slideshow::step(self.pos, self.order.len(), forward, endless) {
            Some(pos) if pos != self.pos => {
                self.pos = pos;
                self.forward = forward;
                true
            }
            _ => false,
        }
    }

    /// The slideshow's next picture (to load ahead).
    fn next_up(&self) -> Option<usize> {
        let (settings, _) = self.slideshow.as_ref()?;
        let pos = crate::slideshow::step(self.pos, self.order.len(), true, settings.endless)?;
        Some(self.order[pos]).filter(|&i| i != self.wanted())
    }

    fn transition(&self) -> crate::config::SlideTransition {
        self.slideshow
            .as_ref()
            .map_or(crate::config::SlideTransition::None, |(s, _)| s.transition)
    }

    /// Put a loaded picture on screen (the one there becomes `previous`).
    fn show(&mut self, index: usize, texture: egui::TextureHandle) {
        let now = Instant::now();
        let instant = self.transition() == crate::config::SlideTransition::None;
        self.previous = if instant { None } else { self.current.take() };
        self.current = Some(ShownPicture {
            index,
            texture,
            since: now,
        });
        self.error = None;
    }

    /// A picture arrived from the loading thread.
    fn receive(
        &mut self,
        ctx: &egui::Context,
        path: &std::path::Path,
        result: Result<Picture, String>,
    ) {
        let Some(index) = self.files.iter().position(|e| e.path == path) else {
            return;
        };
        self.loading.retain(|&i| i != index);
        let wanted = index == self.wanted();
        if !wanted && Some(index) != self.next_up() {
            return; // stepped on meanwhile
        }
        match result {
            Ok(pic) => {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([pic.width, pic.height], &pic.rgba);
                let texture = ctx.load_texture("picture", image, egui::TextureOptions::LINEAR);
                if wanted {
                    self.show(index, texture);
                } else {
                    self.ahead = Some((index, texture));
                }
            }
            Err(e) => {
                log::warn!("cannot show {}: {e}", path.display());
                if wanted {
                    self.error = Some((index, e, Instant::now()));
                }
            }
        }
    }
}

struct MusicView {
    back: Browse,
    player: AudioPlayer,
    /// The folder's music files; playback started at `start`.
    tracks: Vec<Entry>,
    start: usize,
    /// The configured folder (cover files must be inside it).
    root: PathBuf,
    /// Cover art of the current track (embedded or a cover file in its folder).
    cover: Option<(cover::Source, egui::TextureHandle)>,
    /// The track whose cover was asked for last, and where the answer arrives.
    cover_track: Option<PathBuf>,
    cover_rx: Option<Receiver<Option<cover::Cover>>>,
    /// The track last put on the recently played list.
    recorded: Option<PathBuf>,
}

impl MusicView {
    /// Show the cover of `track`: ask a thread for it when the track changes, take the
    /// answer when it's there. The old cover stays until then (no flicker).
    fn update_cover(&mut self, ctx: &egui::Context, track: Option<&std::path::Path>) {
        if let Some(result) = self.cover_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.cover_rx = None;
            self.cover = match result {
                None => None,
                Some(cover::Cover {
                    source,
                    picture: Some(p),
                }) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let texture = ctx.load_texture("cover", image, egui::TextureOptions::LINEAR);
                    Some((source, texture))
                }
                // Same folder image as before.
                Some(cover::Cover { picture: None, .. }) => self.cover.take(),
            };
        }
        let Some(track) = track else { return };
        if self.cover_track.as_deref() == Some(track) {
            return;
        }
        self.cover_track = Some(track.to_path_buf());
        let (tx, rx) = mpsc::channel();
        self.cover_rx = Some(rx); // an older request's answer goes nowhere
        let (track, root, ctx) = (track.to_path_buf(), self.root.clone(), ctx.clone());
        let current = self.cover.as_ref().map(|(source, _)| source.clone());
        std::thread::spawn(move || {
            let _ = tx.send(cover::load(&track, &root, current.as_ref(), 640));
            ctx.request_repaint();
        });
    }
}

/// The radio screen: one of the home screen's stations, left / right for the others.
struct RadioView {
    stations: Vec<&'static Channel>,
    index: usize,
    player: AudioPlayer,
}

impl RadioView {
    fn station(&self) -> &'static Channel {
        self.stations[self.index]
    }
}

/// Select the entry with this path (when coming back to the browser).
fn select(mut browse: Browse, path: &std::path::Path) -> Browse {
    if let Some(i) = browse.entries.iter().position(|e| e.path == path) {
        browse.selected = i;
    }
    browse
}

struct CalibrateView {
    calibration: Calibration,
    /// Set when all buttons are through: the summary shows until a press or 20 s.
    done: Option<Instant>,
}

struct PadSetupView {
    setup: crate::pad_setup::PadSetup,
    /// Set when it is over; `true` if something was saved.
    done: Option<(Instant, bool)>,
}

/// Channels from the background threads into the UI.
pub struct Inputs {
    /// Keys of remotes read directly from their device (`remote::spawn`).
    pub remote: Receiver<remote::KeyEvent>,
    /// Gamepads (also read in `remote::spawn`).
    pub pads: Receiver<remote::PadEvent>,
    /// Requests from the admin interface (control socket).
    pub requests: Receiver<UiRequest>,
}

/// Keys pressed this frame.
#[derive(Default)]
struct Keys {
    enter: bool,
    back: bool,
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    page_up: bool,
    page_down: bool,
    quit: bool,
    /// Media keys (next, previous, play/pause, stop): from the window or via MPRIS.
    media: Vec<MediaCommand>,
    /// Volume keys the window got (built-in `AudioVolume*` or learned keys).
    volume: Vec<VolumeCommand>,
}

impl Keys {
    fn read(ctx: &egui::Context) -> Self {
        ctx.input(|i| Keys {
            enter: i.key_pressed(Key::Enter) || i.key_pressed(Key::Space),
            // Right click: the "return" button of air-mouse remotes.
            back: i.key_pressed(Key::Escape)
                || i.key_pressed(Key::Backspace)
                || i.key_pressed(Key::BrowserBack)
                || i.pointer.secondary_clicked(),
            up: i.key_pressed(Key::ArrowUp),
            down: i.key_pressed(Key::ArrowDown),
            left: i.key_pressed(Key::ArrowLeft),
            right: i.key_pressed(Key::ArrowRight),
            page_up: i.key_pressed(Key::PageUp),
            page_down: i.key_pressed(Key::PageDown),
            quit: i.modifiers.ctrl && i.key_pressed(Key::Q),
            media: [
                (Key::MediaTrackNext, MediaCommand::Next),
                (Key::MediaTrackPrevious, MediaCommand::Previous),
                (Key::MediaPlayPause, MediaCommand::PlayPause),
                (Key::MediaStop, MediaCommand::Stop),
            ]
            .into_iter()
            .filter(|(key, _)| i.key_pressed(*key))
            .map(|(_, command)| command)
            .collect(),
            // Up/down repeat while held; mute doesn't.
            volume: i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        ..
                    } => match key {
                        Key::AudioVolumeUp => Some(VolumeCommand::Up),
                        Key::AudioVolumeDown => Some(VolumeCommand::Down),
                        Key::AudioVolumeMute if !repeat => Some(VolumeCommand::Mute),
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
        })
    }

    fn media(&self, command: MediaCommand) -> bool {
        self.media.contains(&command)
    }

    /// A remote button learned in the calibration (or read from the device).
    fn apply(&mut self, action: Action) {
        match action {
            Action::Ok => self.enter = true,
            Action::Back => self.back = true,
            Action::Up => self.up = true,
            Action::Down => self.down = true,
            Action::Left => self.left = true,
            Action::Right => self.right = true,
            Action::PlayPause => self.media.push(MediaCommand::PlayPause),
            Action::Next => self.media.push(MediaCommand::Next),
            Action::Previous => self.media.push(MediaCommand::Previous),
            Action::VolumeUp | Action::VolumeDown | Action::Mute => {
                // A learned key may be a built-in one too (AudioVolumeUp): count it once.
                if let Some(command) = action.volume()
                    && !self.volume.contains(&command)
                {
                    self.volume.push(command);
                }
            }
            Action::Home => {} // held, see App::home_button
        }
    }

    /// For vertical lists: up/left = previous, down/right = next.
    fn prev(&self) -> bool {
        self.up || self.left
    }
    fn next(&self) -> bool {
        self.down || self.right
    }
}

/// "Volume 45 %", "Muted" or that there is no volume control.
fn volume_text(shown: volume::Shown) -> String {
    match shown {
        volume::Shown::Level(l) if l.muted => tr!("Muted").into(),
        volume::Shown::Level(l) => tr!("Volume {percent} %", percent = l.percent),
        volume::Shown::Unavailable => tr!("No volume control found").into(),
    }
}

/// The running screensaver (see `screensaver`).
enum Saver {
    /// The moving title, painted by us.
    Title { started: Instant },
    /// mpv with the aerial videos, in front of our window.
    Aerial { child: Child, started: Instant },
}

/// What the Blu-ray tile shows.
struct BlurayTile {
    available: bool,
    title: String,
    subtitle: String,
    device: Option<PathBuf>,
    disc_key: Option<String>,
    /// Stable id of the disc (for cache and resume); `None` if the disc has no UUID/label.
    disc_id: Option<String>,
    /// Estimated progress (0–1) while the disc is being read.
    progress: Option<f32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    /// (b) Resume the main movie at this position.
    Resume(f64),
    MainMovie,
    DiscMenu,
    Eject,
    Back,
}

/// The options shown for a Blu-ray. "Resume" only appears if the movie was played before,
/// "Disc menu" only if the parents allow it.
fn choices(resume: Option<f64>, allow_disc_menu: bool) -> Vec<Choice> {
    let mut list = Vec::new();
    if let Some(pos) = resume {
        list.push(Choice::Resume(pos));
    }
    list.push(Choice::MainMovie);
    if allow_disc_menu {
        list.push(Choice::DiscMenu);
    }
    list.extend([Choice::Eject, Choice::Back]);
    list
}

pub struct App {
    ctx: egui::Context,
    /// Media keys from the desktop (MPRIS); also tells the desktop whether something plays.
    mpris: Mpris,
    media_rx: Receiver<MediaCommand>,
    inputs: Inputs,
    /// The remote's learned buttons (`remote.json`).
    remote_map: RemoteMap,
    /// Device key codes currently held down (for the home button).
    remote_down: std::collections::BTreeSet<u16>,
    /// The admin panel asked for the calibration; starts on the home screen.
    calibrate_requested: bool,
    pad_setup_requested: bool,
    /// When `ui` last ran: under Wayland a window covered by a game gets no frames.
    last_ui_frame: Instant,
    drives_rx: Receiver<Vec<DriveReport>>,
    drives: Vec<DriveReport>,
    scan_tx: Sender<ScanEvent>,
    /// Cancel flags of running disc scans (by disc key).
    scan_cancel: HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    scan_rx: Receiver<ScanEvent>,
    scans: HashMap<String, ScanState>,
    eject_tx: Sender<Result<(), String>>,
    eject_rx: Receiver<Result<(), String>>,
    config: SharedConfig,
    screen: Screen,
    /// Focused tile on the home screen: (row, column). Row 0: discs, row 1: folders.
    focus: (usize, usize),
    /// The lock button (top right) has the focus instead of a tile.
    top_focus: Option<TopButton>,
    /// Asking for the PIN to exit the media center.
    exit_view: Option<LockView>,
    /// When a parent last entered the PIN to switch the home screen: a lock on the new one
    /// (locks are per home screen) then offers the unlock choices without asking again.
    pin_switched: Option<Instant>,
    /// Since when a gamepad holds select + start (closes a program).
    pad_close_since: Option<Instant>,
    /// The power button being held (log out / shut down).
    power_hold: crate::power::PowerHold,
    /// Horizontal scroll per row kind, vertical scroll of the rows.
    row_scroll_x: HashMap<usize, f32>,
    rows_scroll_y: f32,
    /// The browser window program (`curator-web`), if installed.
    web_helper: Option<PathBuf>,
    /// Whether each folder (by id) can be read; refreshed every few seconds.
    folder_ok: HashMap<String, bool>,
    /// The home screen's folder ids and how many favorites they have (`None`: count again,
    /// e.g. after starring something).
    favorites_tile: Option<(Vec<String>, usize)>,
    folder_checked: Option<Instant>,
    /// Since when the remote's home button is held; `home_done` once it went home (until
    /// the button is released).
    home_since: Option<Instant>,
    home_done: bool,
    /// Website logos by website id: file time of the loaded logo and its texture.
    logos: HashMap<String, (std::time::SystemTime, Option<egui::TextureHandle>)>,
    /// TV / radio logos (built in), decoded when first shown.
    channel_logos: HashMap<(ChannelKind, String), Option<egui::TextureHandle>>,
    /// The TV channel on screen (mpv's media title), for the statistics.
    tv_title: Option<std::sync::Arc<std::sync::Mutex<Option<String>>>>,
    logo_tx: Sender<(String, std::time::SystemTime, Result<Picture, String>)>,
    logo_rx: Receiver<(String, std::time::SystemTime, Result<Picture, String>)>,
    /// Program and emulator tile pictures by file name (never changed: a new upload gets a
    /// new name); `None`: loading or unreadable.
    tile_images: HashMap<String, Option<egui::TextureHandle>>,
    tile_image_tx: Sender<(String, Result<Picture, String>)>,
    tile_image_rx: Receiver<(String, Result<Picture, String>)>,
    picture_tx: Sender<(PathBuf, Result<Picture, String>)>,
    picture_rx: Receiver<(PathBuf, Result<Picture, String>)>,
    /// Whether our window is currently pushed below a running player.
    window_below_player: bool,
    /// AirPlay receiver (UxPlay), switched with its button (off at every start).
    airplay: crate::airplay::AirPlay,
    airplay_on: bool,
    /// UxPlay is installed: the AirPlay button is shown.
    airplay_installed: bool,
    /// The card with the song playing over AirPlay was hidden (until the client leaves;
    /// OK on the AirPlay button shows it again).
    airplay_card_hidden: bool,
    /// The card's selected button (0 = hide, 1 = AirPlay off).
    airplay_card_selected: usize,
    /// The song's cover as a texture, with the number of the picture it was made from.
    airplay_cover: Option<(u64, egui::TextureHandle)>,
    /// Usage time and lock state (shared with the control socket).
    tracker: SharedTracker,
    /// The lock screen, while locked.
    lock: Option<LockView>,
    last_tick: Instant,
    /// Fractions of a second not yet added to the usage.
    usage_carry: f64,
    last_input: Instant,
    pin_tx: Sender<bool>,
    pin_rx: Receiver<bool>,
    /// System volume (remote's volume buttons) and the last change already passed to mpv.
    volume: Volume,
    volume_seen: Option<Instant>,
    /// A desktop handles the standard volume keys (not in the kiosk session).
    desktop_volume: bool,
    /// The screensaver, while it runs, and the last input (any key, click, pointer move,
    /// remote button) it waits for.
    saver: Option<Saver>,
    last_activity: Instant,
    /// Keeps the computer from blanking the screen while we have our own screensaver.
    inhibitor: inhibit::Inhibitor,
    /// Connected gamepads, and when the game was last advanced.
    pads: Pads,
    pong_tick: Instant,
    /// The screen in physical pixels (last frame), for a program's own X server.
    screen_px: [u32; 2],
    /// When the mouse was last used (the cursor hides in games).
    last_mouse: Instant,
    /// The home screen shown (to notice a switch), the usage statistics, and what the
    /// running player / website is (for them).
    shown_screen: String,
    stats: crate::stats::Recorder,
    playing_activity: Option<Activity>,
    /// The current kind of screen and since when (see `just_opened`).
    screen_kind: std::mem::Discriminant<Screen>,
    screen_since: Instant,
    /// OK (a key, the mouse button, the remote's or a gamepad's button) is held down.
    ok_held: bool,
    /// A press that may become a long press, and when it was last looked at (a press
    /// nobody follows any more, e.g. under the lock screen, is dropped).
    hold: Option<(crate::long_press::Hold<HoldTarget>, Instant)>,
    /// A long press opened a menu: it takes no OK until that press is let go.
    wait_release: bool,
    wallpaper: WallpaperState,
    /// Search indexes (built in the background) and when they were last checked against
    /// the config.
    indexer: crate::search::Indexer,
    search_synced: Option<Instant>,
}

impl App {
    pub fn new(
        ctx: egui::Context,
        config: SharedConfig,
        tracker: SharedTracker,
        inputs: Inputs,
        search: crate::search::Shared,
    ) -> Self {
        let repaint = ctx.clone();
        let indexer = crate::search::Indexer::spawn(search, move || repaint.request_repaint());
        let (drives_tx, drives_rx) = mpsc::channel();
        let repaint = ctx.clone();
        disc::spawn_watcher(Duration::from_secs(2), drives_tx, move || {
            repaint.request_repaint()
        });
        let (scan_tx, scan_rx) = mpsc::channel();
        let (eject_tx, eject_rx) = mpsc::channel();
        let (picture_tx, picture_rx) = mpsc::channel();
        let (pin_tx, pin_rx) = mpsc::channel();
        let (media_tx, media_rx) = mpsc::channel();
        let (logo_tx, logo_rx) = mpsc::channel();
        let (tile_image_tx, tile_image_rx) = mpsc::channel();
        let repaint = ctx.clone();
        let mpris = Mpris::start(media_tx, move || repaint.request_repaint());
        let repaint = ctx.clone();
        let volume = Volume::spawn(move || repaint.request_repaint());
        let desktop_volume = volume::desktop_handles_keys();
        log::info!(
            "volume keys: {}",
            if desktop_volume {
                "handled by the desktop (learned non-standard buttons: by us)"
            } else {
                "handled by the media center"
            }
        );
        Self {
            ctx,
            mpris,
            media_rx,
            inputs,
            remote_map: RemoteMap::load(),
            remote_down: Default::default(),
            calibrate_requested: false,
            pad_setup_requested: false,
            last_ui_frame: Instant::now(),
            drives_rx,
            drives: Vec::new(),
            scan_tx,
            scan_cancel: HashMap::new(),
            scan_rx,
            scans: HashMap::new(),
            eject_tx,
            eject_rx,
            config,
            screen: Screen::Home,
            focus: (0, 0),
            top_focus: None,
            exit_view: None,
            pin_switched: None,
            pad_close_since: None,
            power_hold: Default::default(),
            row_scroll_x: HashMap::new(),
            rows_scroll_y: 0.0,
            web_helper: find_web_helper(),
            folder_ok: HashMap::new(),
            favorites_tile: None,
            folder_checked: None,
            home_since: None,
            home_done: false,
            logos: HashMap::new(),
            channel_logos: HashMap::new(),
            tv_title: None,
            logo_tx,
            logo_rx,
            tile_images: HashMap::new(),
            tile_image_tx,
            tile_image_rx,
            picture_tx,
            picture_rx,
            window_below_player: false,
            airplay: crate::airplay::AirPlay::default(),
            airplay_on: false,
            airplay_installed: crate::airplay::installed(),
            airplay_card_hidden: false,
            airplay_card_selected: 0,
            airplay_cover: None,
            tracker,
            lock: None,
            last_tick: Instant::now(),
            usage_carry: 0.0,
            last_input: Instant::now(),
            pin_tx,
            pin_rx,
            volume,
            volume_seen: None,
            desktop_volume,
            saver: None,
            last_activity: Instant::now(),
            inhibitor: inhibit::Inhibitor::spawn(),
            pads: Pads::default(),
            pong_tick: Instant::now(),
            screen_px: [1920, 1080],
            last_mouse: Instant::now(),
            shown_screen: String::new(),
            stats: Default::default(),
            playing_activity: None,
            screen_kind: std::mem::discriminant(&Screen::Home),
            screen_since: Instant::now(),
            ok_held: false,
            hold: None,
            wait_release: false,
            wallpaper: WallpaperState::default(),
            indexer,
            search_synced: None,
        }
    }

    /// In a game with a gamepad connected: no mouse cursor while the mouse isn't used.
    fn hide_cursor_in_games(&mut self, ctx: &egui::Context) {
        let moved = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                )
            })
        });
        if moved {
            self.last_mouse = Instant::now();
        }
        let in_game = matches!(
            self.screen,
            Screen::Pong(_) | Screen::Bricks(_) | Screen::Blocks(_) | Screen::Dodger(_)
        );
        let idle = self.last_mouse.elapsed();
        if crate::gamepad::hide_cursor(in_game, self.pads.count(), idle) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else if in_game && self.pads.count() > 0 {
            // Menus don't repaint by themselves: be there when it's time to hide it.
            ctx.request_repaint_after(crate::gamepad::CURSOR_HIDES_AFTER.saturating_sub(idle));
        }
    }

    /// Set the theme for this frame and paint the background: the wallpaper (if one is set
    /// and loaded) with its blurred copy for the glass boxes, else the theme's color. Games
    /// and the picture viewer keep their dark look.
    fn paint_background(&mut self, ctx: &egui::Context, painter: &egui::Painter, screen: Rect) {
        let home = self.config().0.home;
        let px = screen.size() * ctx.pixels_per_point();
        self.screen_px = [px.x.round().max(1.0) as u32, px.y.round().max(1.0) as u32];
        // Never more than 4K: the texture would only cost memory.
        let shrink = (3840.0 / px.x).min(2160.0 / px.y).min(1.0);
        let wanted = home.wallpaper.map(|file| WallpaperKey {
            file,
            blur: home.wallpaper_blur,
            size: [
                (px.x * shrink).round().max(1.0) as u32,
                (px.y * shrink).round().max(1.0) as u32,
            ],
        });
        self.update_wallpaper(ctx, wanted);
        let own_look = matches!(
            self.screen,
            Screen::Pong(_)
                | Screen::Bricks(_)
                | Screen::Blocks(_)
                | Screen::Dodger(_)
                | Screen::Picture(_)
                | Screen::PadSetup(_)
        );
        let shown =
            self.wallpaper.shown.as_ref().filter(|(key, ..)| {
                Some(&key.file) == self.wallpaper.wanted.as_ref().map(|w| &w.file)
            });
        match shown {
            Some((_, background, glass)) if !own_look => {
                theme::set(home.theme, None);
                let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                painter.image(background.id(), screen, full, Color32::WHITE);
                painter.rect_filled(screen, 0.0, theme::wallpaper_veil());
                theme::set(
                    home.theme,
                    Some(theme::Glass {
                        texture: glass.id(),
                        screen,
                    }),
                );
            }
            _ => {
                let t = if own_look {
                    theme::Theme::Dark
                } else {
                    home.theme
                };
                theme::set(t, None);
                painter.rect_filled(screen, 0.0, theme::bg());
            }
        }
    }

    /// Start making the wanted wallpaper (in a thread) and take a finished one.
    fn update_wallpaper(&mut self, ctx: &egui::Context, wanted: Option<WallpaperKey>) {
        let w = &mut self.wallpaper;
        if let Some(job) = &w.job {
            match job.try_recv() {
                Ok(Ok(done)) => {
                    w.job = None;
                    if let Some(key) = w.wanted.clone() {
                        let image = |img: &image::RgbaImage| {
                            egui::ColorImage::from_rgba_unmultiplied(
                                [img.width() as usize, img.height() as usize],
                                img.as_raw(),
                            )
                        };
                        let options = egui::TextureOptions::LINEAR;
                        let background =
                            ctx.load_texture("wallpaper", image(&done.background), options);
                        let glass =
                            ctx.load_texture("wallpaper-glass", image(&done.glass), options);
                        w.shown = Some((key, background, glass));
                    }
                }
                Ok(Err(e)) => {
                    log::warn!("wallpaper: {e}");
                    w.job = None;
                    w.shown = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => w.job = None,
            }
        }
        if wanted == w.wanted {
            return;
        }
        w.wanted = wanted.clone();
        let Some(key) = wanted else {
            w.shown = None; // switched off: back to the plain background at once
            return;
        };
        // A new job replaces a running one (its result is dropped with the channel).
        let Some(path) = store::wallpapers_dir().map(|d| d.join(&key.file)) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cache = store::wallpaper_cache_dir();
            let [width, height] = key.size;
            let result = crate::wallpaper::load(&path, cache.as_deref(), width, height, key.blur);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        w.job = Some(rx);
    }

    /// Did the current screen open less than `JUST_OPENED` ago? Then it takes no OK / clicks.
    fn just_opened(&self) -> bool {
        self.screen_since.elapsed() < JUST_OPENED
    }

    /// OK went down on something that has start options: wait whether it's a long press.
    fn start_hold(&mut self, target: HoldTarget) {
        if self.hold.is_none() {
            let now = Instant::now();
            self.hold = Some((crate::long_press::Hold::new(target, now), now));
        }
    }

    /// Follow the press (`current`: what is selected now). Paint its progress with the
    /// returned `Holding`.
    fn follow_hold(
        &mut self,
        current: Option<HoldTarget>,
    ) -> Option<crate::long_press::Outcome<HoldTarget>> {
        use crate::long_press::Outcome;
        let (hold, seen) = self.hold.as_mut()?;
        let now = Instant::now();
        let outcome = if now.duration_since(*seen) > Duration::from_millis(300) {
            Outcome::Cancelled // not followed for a while (lock screen, screensaver, …)
        } else {
            hold.update(self.ok_held, current.as_ref(), now)
        };
        *seen = now;
        match outcome {
            Outcome::Holding(_) => self.ctx.request_repaint(),
            Outcome::Long(_) => {
                self.hold = None;
                self.wait_release = true;
            }
            Outcome::Short(_) | Outcome::Cancelled => self.hold = None,
        }
        Some(outcome)
    }

    /// Is OK held anywhere? Keys and the mouse of our window, learned window keys, the
    /// remote's OK from its device and gamepad buttons.
    fn read_ok_held(&self, ctx: &egui::Context) -> bool {
        self.ok_held(ctx) || ctx.input(|i| i.pointer.primary_down()) || self.pads.button_held()
    }

    /// The current config (may change at any time through a reload).
    /// The active home screen's settings plus the shared ones, and the config's error.
    fn config(&self) -> (View, Option<String>) {
        let active = self
            .tracker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active()
            .map(str::to_string);
        let state = self.config.lock().unwrap_or_else(|p| p.into_inner());
        (state.config.view(active.as_deref()), state.error.clone())
    }

    /// The websites of all home screens (for their logos).
    fn all_websites(&self) -> Vec<crate::config::WebsiteSettings> {
        let state = self.config.lock().unwrap_or_else(|p| p.into_inner());
        state
            .config
            .home_screens
            .iter()
            .flat_map(|s| s.websites.iter().cloned())
            .collect()
    }

    /// What is used right now, for the statistics (`None`: menus, home screen, lock screen).
    fn current_activity(&self, config: &View) -> Option<Activity> {
        if self.lock.is_some() {
            return None;
        }
        if self.airplay.connected() {
            let client = self.airplay.state().client.unwrap_or_default();
            return Some(Activity::new(Category::Airplay, client, ""));
        }
        let folder_name = |id: &str| {
            config
                .folders
                .iter()
                .find(|f| f.id == id)
                .map_or_else(|| id.to_string(), |f| f.name.clone())
        };
        match &self.screen {
            Screen::Playing {
                stopping: None,
                kind: PlayKind::Tv,
                ..
            } => {
                let title = self
                    .tv_title
                    .as_ref()
                    .and_then(|t| t.lock().unwrap_or_else(|p| p.into_inner()).clone());
                match title {
                    Some(channel) => Some(Activity::new(Category::Tv, channel, "")),
                    None => self.playing_activity.clone(),
                }
            }
            Screen::Playing { stopping: None, .. } => self.playing_activity.clone(),
            Screen::Radio(view) => Some(Activity::new(
                Category::Radio,
                view.station().name.clone(),
                "",
            )),
            Screen::Music(view) => {
                let index = view.start + view.player.state().playlist_pos.unwrap_or(0);
                let track = view.tracks.get(index)?;
                let detail = track
                    .path
                    .strip_prefix(&view.root)
                    .map_or_else(|_| track.name.clone(), |p| p.to_string_lossy().into_owned());
                Some(Activity::new(
                    Category::Music,
                    folder_name(&view.back.folder_id),
                    detail,
                ))
            }
            Screen::Picture(view) => Some(Activity::new(
                Category::Pictures,
                folder_name(&view.back.folder_id),
                view.back.sub.join("/"),
            )),
            Screen::Pong(_) => Some(Activity::new(Category::Game, "Ping Pong", "")),
            Screen::Bricks(_) => Some(Activity::new(Category::Game, "Brick Breaker", "")),
            Screen::Blocks(_) => Some(Activity::new(Category::Game, "Block Stacker", "")),
            Screen::Dodger(_) => Some(Activity::new(Category::Game, "Star Dodger", "")),
            _ => None,
        }
    }

    /// Pull updates from background threads.
    /// The remote calibration: asks for one button after the other (see `remote::Calibration`).
    fn calibrate_screen(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        remote_events: &[remote::KeyEvent],
        desktop_media: &[MediaCommand],
    ) {
        let Screen::Calibrate(view) = &mut self.screen else {
            return;
        };
        let now = Instant::now();
        let mut window_presses: Vec<String> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        ..
                    } => Some(format!("key:{}", key.name())),
                    egui::Event::PointerButton {
                        button,
                        pressed: true,
                        ..
                    } => Some(format!("mouse:{button:?}").to_lowercase()),
                    _ => None,
                })
                .collect()
        });
        // Desktops grab media keys (they never reach the window) and pass them on via MPRIS.
        window_presses.extend(
            desktop_media
                .iter()
                .map(|c| format!("desktop:{c:?}").to_lowercase()),
        );
        let center = screen_rect.center();
        let font = |size: f32| FontId::proportional(size * s);
        painter.text(
            Pos2::new(center.x, screen_rect.min.y + 110.0 * s),
            Align2::CENTER_CENTER,
            tr!("Remote setup"),
            font(52.0),
            theme::text(),
        );

        if let Some(done) = view.done {
            // Summary; any button (or 20 s) closes it.
            let mut lines = vec![
                tr!("Saved. Your remote's buttons:").to_string(),
                String::new(),
            ];
            for action in Action::ALL {
                lines.push(format!(
                    "{}:  {}",
                    crate::i18n::tr(action.label()),
                    view.calibration.map.describe_with(action, crate::i18n::tr)
                ));
            }
            painter.text(
                center,
                Align2::CENTER_CENTER,
                lines.join("\n"),
                font(26.0),
                theme::text(),
            );
            painter.text(
                Pos2::new(center.x, screen_rect.max.y - 70.0 * s),
                Align2::CENTER_CENTER,
                tr!("Press any button to continue"),
                font(24.0),
                theme::text_dim(),
            );
            let pressed = !window_presses.is_empty() || remote_events.iter().any(|e| e.value == 1);
            if done.elapsed() > Duration::from_secs(20)
                || (done.elapsed() > Duration::from_secs(1) && pressed)
            {
                self.screen = Screen::Home;
            }
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }

        for e in remote_events.iter().filter(|e| e.value == 1) {
            view.calibration.device_press(e.code, now);
        }
        for w in window_presses {
            view.calibration.window_press(w, now);
        }
        if view.calibration.tick(now) {
            let map = view.calibration.map.clone();
            if let Err(e) = map.save() {
                log::warn!("could not save the remote's buttons: {e}");
            }
            log::info!("remote calibrated: {map:?}");
            self.remote_map = map;
            view.done = Some(now);
            ctx.request_repaint();
            return;
        }
        let Some(action) = view.calibration.current() else {
            return;
        };
        // In mouse mode many remotes send other codes (clicks, desktop media keys).
        painter.text(
            Pos2::new(center.x, screen_rect.min.y + 175.0 * s),
            Align2::CENTER_CENTER,
            tr!("Switch the remote's mouse / pointer mode off first."),
            font(28.0),
            Color32::from_rgb(0xff, 0xb4, 0x5c),
        );
        painter.text(
            Pos2::new(center.x, center.y - 150.0 * s),
            Align2::CENTER_CENTER,
            tr!(
                "Button {n} of {total}",
                n = view.calibration.step() + 1,
                total = Action::ALL.len()
            ),
            font(26.0),
            theme::text_dim(),
        );
        painter.text(
            Pos2::new(center.x, center.y - 60.0 * s),
            Align2::CENTER_CENTER,
            tr!("Press this button on the remote:"),
            font(32.0),
            theme::text(),
        );
        painter.text(
            Pos2::new(center.x, center.y + 20.0 * s),
            Align2::CENTER_CENTER,
            crate::i18n::tr(action.label()),
            font(72.0),
            theme::accent(),
        );
        painter.text(
            Pos2::new(center.x, center.y + 110.0 * s),
            Align2::CENTER_CENTER,
            tr!(
                "No such button? It's skipped in {secs} s.",
                secs = view.calibration.seconds_left(now)
            ),
            font(24.0),
            theme::text_dim(),
        );
        if let Some(message) = &view.calibration.message {
            painter.text(
                Pos2::new(center.x, center.y + 170.0 * s),
                Align2::CENTER_CENTER,
                message,
                font(26.0),
                Color32::from_rgb(0xff, 0xb4, 0x5c),
            );
        }
        let learned: Vec<String> = Action::ALL
            .iter()
            .take(view.calibration.step())
            .map(|a| match view.calibration.map.buttons.get(a) {
                Some(_) => format!("{} ✓", crate::i18n::tr(a.label())),
                None => format!("{} –", crate::i18n::tr(a.label())),
            })
            .collect();
        painter.text(
            Pos2::new(center.x, screen_rect.max.y - 70.0 * s),
            Align2::CENTER_CENTER,
            learned.join("    "),
            font(22.0),
            theme::text_dim(),
        );
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn device_home_held(&self) -> bool {
        self.remote_down.iter().any(|c| self.remote_map.is_home(*c))
    }

    /// Counts how long home is held and goes home after `HOME_HOLD`. True: still counting.
    fn track_home_hold(&mut self, held: bool) -> bool {
        if !held {
            self.home_since = None;
            self.home_done = false;
            return false;
        }
        if self.home_done {
            return false;
        }
        let since = *self.home_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= HOME_HOLD {
            self.home_done = true;
            self.go_home();
            return false;
        }
        true
    }

    /// The gamepad setup: asks for one SNES button after the other (see `pad_setup`).
    fn pad_setup_screen(
        &mut self,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        pad_events: &[remote::PadEvent],
        keys_back: bool,
        any_remote_press: bool,
    ) {
        use crate::pad_setup::{SetupEnd, SnesButton};
        let ctx = painter.ctx().clone();
        let Screen::PadSetup(view) = &mut self.screen else {
            return;
        };
        let now = Instant::now();
        let center = screen_rect.center();
        let font = |size: f32| FontId::proportional(size * s);
        painter.text(
            Pos2::new(center.x, screen_rect.min.y + 110.0 * s),
            Align2::CENTER_CENTER,
            tr!("Gamepad setup"),
            font(52.0),
            theme::text(),
        );
        if let Some((done, saved)) = view.done {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                if saved {
                    tr!("Saved. SNES games use these buttons on this gamepad now.")
                } else {
                    tr!("No button was learned, so nothing changed.")
                },
                font(32.0),
                theme::text(),
            );
            painter.text(
                Pos2::new(center.x, screen_rect.max.y - 70.0 * s),
                Align2::CENTER_CENTER,
                tr!("Press any button to continue"),
                font(24.0),
                theme::text_dim(),
            );
            let pressed = keys_back
                || any_remote_press
                || pad_events
                    .iter()
                    .any(|e| matches!(e.input, remote::PadInput::Button { pressed: true, .. }));
            if done.elapsed() > Duration::from_secs(10)
                || (done.elapsed() > Duration::from_secs(1) && pressed)
            {
                self.screen = Screen::Home;
            }
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        if keys_back {
            self.screen = Screen::Home;
            return;
        }
        for event in pad_events {
            view.setup.event(event, self.pads.identity(event.pad), now);
        }
        if let Some(end) = view.setup.tick(now) {
            let profile = view.setup.profile();
            let mut saved = false;
            if let (SetupEnd::Finished, Some(profile)) = (end, profile) {
                log::info!("gamepad set up: {profile:?}");
                match crate::pad_setup::remember(profile) {
                    Ok(()) => saved = true,
                    Err(e) => log::warn!("could not save the gamepad's buttons: {e}"),
                }
            }
            view.done = Some((now, saved));
            ctx.request_repaint();
            return;
        }
        if view.setup.waiting_for_pad() {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                tr!("Press any button on the gamepad you want to set up"),
                font(40.0),
                theme::accent(),
            );
            painter.text(
                Pos2::new(center.x, center.y + 90.0 * s),
                Align2::CENTER_CENTER,
                tr!(
                    "Back / Esc: cancel. Closes in {secs} s.",
                    secs = view.setup.seconds_left(now)
                ),
                font(24.0),
                theme::text_dim(),
            );
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let Some(button) = view.setup.current() else {
            return;
        };
        painter.text(
            Pos2::new(center.x, center.y - 150.0 * s),
            Align2::CENTER_CENTER,
            tr!(
                "Button {n} of {total}",
                n = view.setup.step() + 1,
                total = SnesButton::ALL.len()
            ),
            font(26.0),
            theme::text_dim(),
        );
        painter.text(
            Pos2::new(center.x, center.y - 60.0 * s),
            Align2::CENTER_CENTER,
            tr!("Press this button on the gamepad:"),
            font(32.0),
            theme::text(),
        );
        painter.text(
            Pos2::new(center.x, center.y + 20.0 * s),
            Align2::CENTER_CENTER,
            crate::i18n::tr(button.label()),
            font(72.0),
            theme::accent(),
        );
        painter.text(
            Pos2::new(center.x, center.y + 110.0 * s),
            Align2::CENTER_CENTER,
            tr!(
                "No such button? It's skipped in {secs} s.",
                secs = view.setup.seconds_left(now)
            ),
            font(24.0),
            theme::text_dim(),
        );
        if let Some(message) = &view.setup.message {
            painter.text(
                Pos2::new(center.x, center.y + 170.0 * s),
                Align2::CENTER_CENTER,
                message,
                font(26.0),
                Color32::from_rgb(0xff, 0xb4, 0x5c),
            );
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// Holding the remote's home button (XF86HomePage) for 3 s stops what is playing and
    /// shows the home screen. While a player or website is in front, they handle it
    /// themselves (`player::MPV_HOME_SCRIPT`, `curator-web`).
    fn home_button(&mut self, ui: &egui::Ui, screen_rect: Rect, s: f32) {
        let ctx = ui.ctx();
        let window_home = ctx.input(|i| {
            i.key_down(Key::BrowserHome)
                || self.remote_map.window_keys().any(|(name, action)| {
                    action == Action::Home && Key::from_name(name).is_some_and(|k| i.key_down(k))
                })
        });
        let device_home = self.device_home_held();
        if !self.track_home_hold(window_home || device_home) {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            ui.make_persistent_id("home-hint"),
        ));
        let rect = Rect::from_center_size(
            Pos2::new(screen_rect.center().x, screen_rect.max.y - 120.0 * s),
            Vec2::new(620.0 * s, 64.0 * s),
        );
        painter.rect_filled(
            rect,
            CornerRadius::same((14.0 * s) as u8),
            theme::scrim(210),
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr!("Keep holding to go to the home screen…"),
            FontId::proportional(26.0 * s),
            theme::text(),
        );
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// Start, run and end the screensaver. True while it runs (or this frame's input ended
    /// it): then nothing else handles input or paints.
    fn screensaver(
        &mut self,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        activity: bool,
    ) -> bool {
        let (config, _) = self.config();
        let settings = &config.screensaver;
        self.inhibitor
            .set(settings.mode != crate::config::ScreensaverMode::Off);
        // mpv ended by itself: a key it got, or it failed (then the title for this round).
        if let Some(Saver::Aerial { child, started }) = &mut self.saver
            && let Ok(Some(status)) = child.try_wait()
        {
            let failed = !status.success() && started.elapsed() < Duration::from_secs(5);
            if failed {
                log::warn!("screensaver: mpv failed ({status}); showing the title instead");
                self.saver = Some(Saver::Title {
                    started: Instant::now(),
                });
            } else {
                self.saver = None;
                self.last_activity = Instant::now();
                return true;
            }
        }
        // Never over a player, website or the remote setup; only if turned on.
        let blocked = settings.mode == crate::config::ScreensaverMode::Off
            || matches!(
                self.screen,
                Screen::Playing { .. } | Screen::Calibrate(_) | Screen::PadSetup(_)
            )
            || matches!(&self.screen, Screen::Pong(v) if matches!(v.state, PongState::Playing(_)))
            || matches!(&self.screen, Screen::Bricks(v)
                if matches!(v.state, crate::bricks::BricksState::Playing(_)))
            || matches!(&self.screen, Screen::Blocks(v)
                if matches!(v.state, crate::blocks::BlocksState::Playing(_)))
            || matches!(&self.screen, Screen::Dodger(v)
                if matches!(v.state, crate::dodger::DodgerState::Playing(_)))
            || matches!(&self.screen, Screen::Picture(v) if v.running())
            || self.airplay.connected();
        if activity || blocked {
            self.last_activity = Instant::now();
            if self.saver.is_some() {
                self.stop_screensaver();
                return true; // the waking input does nothing else
            }
            return false;
        }
        if self.saver.is_none() {
            let idle = self.last_activity.elapsed();
            if !screensaver::due(settings, idle) {
                let wait =
                    Duration::from_secs(u64::from(settings.idle_minutes) * 60).saturating_sub(idle);
                self.ctx
                    .request_repaint_after(wait + Duration::from_millis(50));
                return false;
            }
            self.saver = Some(self.start_screensaver(settings));
        }
        match &self.saver {
            Some(Saver::Title { started }) => {
                let t = started.elapsed().as_secs_f64();
                let [r, g, b] = screensaver::background(t);
                painter.rect_filled(screen_rect, 0.0, Color32::from_rgb(r, g, b));
                let title = if config.home.title.is_empty() {
                    "curator".to_string()
                } else {
                    config.home.title.clone()
                };
                let galley = painter.layout_no_wrap(
                    title,
                    FontId::proportional(84.0 * s),
                    theme::text().gamma_multiply(0.55),
                );
                let size = galley.size();
                let [x, y] = screensaver::title_position(
                    t as f32,
                    [screen_rect.width(), screen_rect.height()],
                    [size.x, size.y],
                );
                painter.galley(screen_rect.min + Vec2::new(x, y), galley, theme::text());
                self.ctx.request_repaint_after(Duration::from_millis(33));
            }
            Some(Saver::Aerial { .. }) => {
                // mpv is in front; our window stays dark behind it.
                painter.rect_filled(screen_rect, 0.0, Color32::BLACK);
                self.ctx.request_repaint_after(Duration::from_millis(500));
            }
            None => {}
        }
        true
    }

    fn start_screensaver(&self, settings: &crate::config::ScreensaverSettings) -> Saver {
        let started = Instant::now();
        if settings.mode == crate::config::ScreensaverMode::Aerial {
            let files = store::aerial_dir()
                .map(|dir| screensaver::aerial_files(&dir, settings))
                .unwrap_or_default();
            if files.is_empty() {
                log::info!("screensaver: no aerial video downloaded yet; showing the title");
            } else if let Some(mut cmd) =
                player::screensaver_command(&files, store::prepare_player_cache().as_deref())
            {
                match cmd.spawn() {
                    Ok(child) => {
                        log::info!("screensaver: {} aerial videos", files.len());
                        return Saver::Aerial { child, started };
                    }
                    Err(e) => log::warn!("screensaver: could not start mpv: {e}"),
                }
            }
        }
        log::info!("screensaver: title");
        Saver::Title { started }
    }

    fn stop_screensaver(&mut self) {
        if let Some(Saver::Aerial { mut child, .. }) = self.saver.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        log::info!("screensaver: ended");
    }

    /// The Ping Pong game: paddles from gamepads, keyboard (W/S, arrows) and the remote.
    fn pong_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
        nav: PadNav,
    ) {
        let dt = self.pong_tick.elapsed().as_secs_f32();
        self.pong_tick = Instant::now();
        let held = |up: Key, down: Key| {
            ui.ctx().input(|i| {
                f32::from(u8::from(i.key_down(down))) - f32::from(u8::from(i.key_down(up)))
            })
        };
        let (keys_left, keys_right) = (held(Key::W, Key::S), held(Key::ArrowUp, Key::ArrowDown));
        // Remote arrows only its input device reports (held down).
        let remote: f32 = self
            .remote_down
            .iter()
            .filter_map(|c| self.remote_map.device_action(*c))
            .map(|a| match a {
                Action::Up => -1.0,
                Action::Down => 1.0,
                _ => 0.0,
            })
            .sum();
        let pads = self.pads.vertical();
        let gamepads = self.pads.count();
        let just_opened = self.just_opened();
        let Screen::Pong(view) = &mut self.screen else {
            return;
        };
        let two_players = match &view.state {
            PongState::Playing(g) | PongState::Paused { game: g, .. } => g.computer.is_none(),
            _ => false,
        };
        // 2 players: 1st gamepad + W/S left, 2nd gamepad + arrows / remote right.
        // 1 player: everything moves the left paddle.
        let (left, right) = if two_players {
            (
                pads.first().copied().unwrap_or(0.0) + keys_left,
                pads.get(1).copied().unwrap_or(0.0) + keys_right + remote,
            )
        } else {
            (
                pads.iter().sum::<f32>() + keys_left + keys_right + remote,
                0.0,
            )
        };
        let input = PongInput {
            left,
            right,
            up: keys.up || nav.up,
            down: keys.down || nav.down,
            enter: keys.enter || nav.enter || nav.pause,
            back: keys.back || nav.back,
            pause: nav.pause,
            gamepads,
            clicks: !just_opened,
        };
        if let PongAction::Quit = view.show(ui, painter, screen_rect, s, dt, &input) {
            self.screen = Screen::Home;
        }
    }

    /// Star Dodger: left / right from gamepads, keyboard (arrows, A/D) and the remote.
    fn dodger_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
        nav: PadNav,
    ) {
        let dt = self.pong_tick.elapsed().as_secs_f32();
        self.pong_tick = Instant::now();
        let keys_x = ui.ctx().input(|i| {
            let held = |k: Key| f32::from(u8::from(i.key_down(k)));
            held(Key::ArrowRight) + held(Key::D) - held(Key::ArrowLeft) - held(Key::A)
        });
        let remote: f32 = self
            .remote_down
            .iter()
            .filter_map(|c| self.remote_map.device_action(*c))
            .map(|a| match a {
                Action::Left => -1.0,
                Action::Right => 1.0,
                _ => 0.0,
            })
            .sum();
        let (typed, erase, space) = typed_letters(ui.ctx());
        let naming = matches!(&self.screen, Screen::Dodger(v)
            if matches!(v.state, crate::dodger::DodgerState::EnterName { .. }));
        let input = crate::dodger::DodgerInput {
            x: self.pads.horizontal() + keys_x + remote,
            up: keys.up || nav.up,
            down: keys.down || nav.down,
            // While typing a name, Space is a letter.
            enter: (keys.enter && !(naming && space)) || nav.enter || nav.pause,
            back: keys.back || nav.back,
            pause: nav.pause,
            clicks: !self.just_opened(),
            left: keys.left || nav.left,
            right: keys.right || nav.right,
            typed,
            erase,
        };
        let Screen::Dodger(view) = &mut self.screen else {
            return;
        };
        if view.show(ui, painter, screen_rect, s, dt, &input) {
            self.screen = Screen::Home;
        }
    }

    /// Brick Breaker: paddle from gamepads (stick / d-pad, any button held = faster), the
    /// keyboard (arrows or A/D, Space = faster) and the remote (arrows, OK held = faster).
    fn bricks_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
        nav: PadNav,
    ) {
        let dt = self.pong_tick.elapsed().as_secs_f32();
        self.pong_tick = Instant::now();
        let (keys_x, keys_fast) = ui.ctx().input(|i| {
            let held = |k: Key| f32::from(u8::from(i.key_down(k)));
            (
                held(Key::ArrowRight) + held(Key::D) - held(Key::ArrowLeft) - held(Key::A),
                i.key_down(Key::Space) || i.key_down(Key::Enter) || i.modifiers.shift,
            )
        });
        let remote: f32 = self
            .remote_down
            .iter()
            .filter_map(|c| self.remote_map.device_action(*c))
            .map(|a| match a {
                Action::Left => -1.0,
                Action::Right => 1.0,
                _ => 0.0,
            })
            .sum();
        let (typed, erase, space) = typed_letters(ui.ctx());
        let naming = matches!(&self.screen, Screen::Bricks(v)
            if matches!(v.state, crate::bricks::BricksState::EnterName { .. }));
        let input = crate::bricks::BricksInput {
            x: self.pads.horizontal() + keys_x + remote,
            fast: keys_fast || self.pads.button_held() || self.ok_held(ui.ctx()),
            up: keys.up || nav.up,
            down: keys.down || nav.down,
            // While typing a name, Space is a letter.
            enter: (keys.enter && !(naming && space)) || nav.enter || nav.pause,
            back: keys.back || nav.back,
            pause: nav.pause,
            clicks: !self.just_opened(),
            left: keys.left || nav.left,
            right: keys.right || nav.right,
            typed,
            erase,
        };
        let Screen::Bricks(view) = &mut self.screen else {
            return;
        };
        if view.show(ui, painter, screen_rect, s, dt, &input) {
            self.screen = Screen::Home;
        }
    }

    /// Block Stacker. 1 player: everything controls the field. 2 players: 1st gamepad and
    /// W/A/S/D on the left field, 2nd gamepad, the arrow keys and the remote on the right one.
    fn blocks_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
        nav: PadNav,
    ) {
        use crate::blocks::{BlocksState, Held, Mode};
        let dt = self.pong_tick.elapsed().as_secs_f32();
        self.pong_tick = Instant::now();
        let ctx = ui.ctx();
        let (typed, erase, space) = typed_letters(ctx);
        let remote = |wanted: Action| {
            self.remote_down
                .iter()
                .any(|c| self.remote_map.device_action(*c) == Some(wanted))
        };
        // Arrow keys, the remote, OK / up to rotate.
        let arrows = ctx.input(|i| Held {
            left: i.key_down(Key::ArrowLeft) || remote(Action::Left),
            right: i.key_down(Key::ArrowRight) || remote(Action::Right),
            down: i.key_down(Key::ArrowDown) || remote(Action::Down),
            rotate_right: keys.up || keys.enter,
            rotate_left: i.key_pressed(Key::Z),
        });
        let letters = ctx.input(|i| Held {
            left: i.key_down(Key::A),
            right: i.key_down(Key::D),
            down: i.key_down(Key::S),
            rotate_right: i.key_pressed(Key::W),
            rotate_left: i.key_pressed(Key::Q),
        });
        let or = |a: Held, b: Held| Held {
            left: a.left || b.left,
            right: a.right || b.right,
            down: a.down || b.down,
            rotate_right: a.rotate_right || b.rotate_right,
            rotate_left: a.rotate_left || b.rotate_left,
        };
        let pads: Vec<Held> = self
            .pads
            .players()
            .iter()
            .map(|p| Held {
                left: p.x <= -0.5,
                right: p.x >= 0.5,
                down: p.y >= 0.5,
                rotate_right: p.rotate_right,
                rotate_left: p.rotate_left,
            })
            .collect();
        let clicks = !self.just_opened();
        let Screen::Blocks(view) = &mut self.screen else {
            return;
        };
        let versus = matches!(&view.state, BlocksState::Playing(g) if g.mode == Mode::Versus);
        let held = if versus {
            [
                or(pads.first().copied().unwrap_or_default(), letters),
                or(pads.get(1).copied().unwrap_or_default(), arrows),
            ]
        } else {
            [
                pads.iter().fold(or(arrows, letters), |a, b| or(a, *b)),
                Held::default(),
            ]
        };
        let playing = matches!(view.state, BlocksState::Playing(_));
        let naming = matches!(view.state, BlocksState::EnterName { .. });
        let input = crate::blocks::BlocksInput {
            held,
            up: keys.up || nav.up,
            down: keys.down || nav.down,
            left: keys.left || nav.left,
            right: keys.right || nav.right,
            enter: (keys.enter && !(naming && space)) || nav.enter || nav.pause,
            // While playing, B / circle rotates; only Start / Select pause on a gamepad.
            back: keys.back || (nav.back && !playing),
            pause: nav.pause,
            clicks,
            typed,
            erase,
        };
        let Screen::Blocks(view) = &mut self.screen else {
            return;
        };
        if view.show(ui, painter, screen_rect, s, dt, &input) {
            self.screen = Screen::Home;
        }
    }

    /// The remote's volume buttons change the system volume (`volume`): from the window
    /// while it's in front, from the device while one of our players or websites is (they
    /// don't change the system volume themselves). Not during the calibration.
    fn volume_keys(
        &mut self,
        focused: bool,
        window_keys: Vec<VolumeCommand>,
        events: &[remote::KeyEvent],
    ) {
        if matches!(self.screen, Screen::Calibrate(_) | Screen::PadSetup(_)) {
            return;
        }
        let mut commands = window_keys;
        // Not focused and nothing of ours in front: someone uses the desktop (development).
        if focused || matches!(self.screen, Screen::Playing { .. }) {
            for e in events.iter().filter(|e| e.value == 1 || e.value == 2) {
                match self
                    .remote_map
                    .device_volume(e.code, focused, self.desktop_volume)
                {
                    Some(VolumeCommand::Mute) if e.value == 2 => {}
                    Some(command) => commands.push(command),
                    None => {}
                }
            }
        }
        for command in commands {
            self.volume.send(command);
        }
        // A new level: show it in mpv too (in front of our window during a video).
        let Some((shown, at)) = self.volume.shown() else {
            return;
        };
        if self.volume_seen == Some(at) {
            return;
        }
        self.volume_seen = Some(at);
        if let Screen::Playing {
            kind,
            stopping: None,
            ..
        } = &self.screen
            && kind.is_media()
        {
            player::mpv_show_text(&store::mpv_socket_path(), &volume_text(shown));
        }
    }

    /// The volume bar (bottom center) for 2 s after a change.
    fn paint_volume(&self, ui: &egui::Ui, screen_rect: Rect, s: f32) {
        const SHOW: Duration = Duration::from_secs(2);
        let Some((shown, at)) = self.volume.shown() else {
            return;
        };
        let age = at.elapsed();
        if age >= SHOW {
            return;
        }
        let ctx = ui.ctx();
        ctx.request_repaint_after(SHOW - age);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            ui.make_persistent_id("volume"),
        ));
        let rect = Rect::from_center_size(
            Pos2::new(screen_rect.center().x, screen_rect.max.y - 220.0 * s),
            Vec2::new(560.0 * s, 110.0 * s),
        );
        painter.rect_filled(
            rect,
            CornerRadius::same((16.0 * s) as u8),
            theme::scrim(220),
        );
        painter.text(
            Pos2::new(rect.center().x, rect.min.y + 32.0 * s),
            Align2::CENTER_CENTER,
            volume_text(shown),
            FontId::proportional(28.0 * s),
            theme::text(),
        );
        if let volume::Shown::Level(level) = shown {
            let bar = Rect::from_min_size(
                Pos2::new(rect.min.x + 36.0 * s, rect.max.y - 38.0 * s),
                Vec2::new(rect.width() - 72.0 * s, 14.0 * s),
            );
            let radius = CornerRadius::same((7.0 * s) as u8);
            painter.rect_filled(bar, radius, Color32::from_white_alpha(40));
            let mut filled = bar;
            filled.set_width(bar.width() * level.percent.min(100) as f32 / 100.0);
            let color = if level.muted {
                theme::text_dim()
            } else {
                theme::accent()
            };
            painter.rect_filled(filled, radius, color);
        }
    }

    /// Stop whatever runs (music, player, website) and show the home screen.
    fn go_home(&mut self) {
        // A mirrored screen ends too (UxPlay starts again, without the client).
        if self.airplay.connected() {
            self.airplay.stop();
        }
        self.screen = match std::mem::replace(&mut self.screen, Screen::Home) {
            Screen::Music(mut view) => {
                view.player.stop();
                Screen::Home
            }
            Screen::Radio(mut view) => {
                view.player.stop();
                Screen::Home
            }
            // Stop the player like Esc does; once it's gone, the home screen follows.
            Screen::Playing {
                mut child,
                started,
                kind,
                stopping,
                ..
            } => {
                if stopping.is_none() {
                    stop_child(&mut child);
                }
                Screen::Playing {
                    child,
                    started,
                    back: None,
                    kind,
                    stopping: Some(stopping.unwrap_or_else(Instant::now)),
                }
            }
            _ => Screen::Home,
        };
    }

    /// Load website logos that are new or changed (the admin interface writes them), drop
    /// those that are gone or turned off. Read-only; decoding happens in a thread.
    fn check_logos(&mut self, websites: &[crate::config::WebsiteSettings]) {
        let wanted: Vec<_> = websites.iter().filter(|w| w.show_logo).collect();
        self.logos
            .retain(|id, _| wanted.iter().any(|w| &w.id == id));
        for site in wanted {
            let Some(path) = store::logo_path(&site.id) else {
                continue;
            };
            let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
                self.logos.remove(&site.id);
                continue;
            };
            if self
                .logos
                .get(&site.id)
                .is_some_and(|(t, _)| *t == modified)
            {
                continue;
            }
            // Remember the time now, so the file isn't decoded twice; keep the old texture
            // until the new one is there.
            let old = self.logos.remove(&site.id).and_then(|(_, t)| t);
            self.logos.insert(site.id.clone(), (modified, old));
            let (tx, id, ctx) = (self.logo_tx.clone(), site.id.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send((id, modified, pictures::load(&path, 384, 384)));
                ctx.request_repaint();
            });
        }
    }

    /// Load the program and emulator tiles' pictures of all home screens (read-only, in a
    /// thread), drop those no longer used.
    fn check_tile_images(&mut self) {
        let wanted: std::collections::HashSet<String> = {
            let state = self.config.lock().unwrap_or_else(|p| p.into_inner());
            state
                .config
                .home_screens
                .iter()
                .flat_map(|s| {
                    let programs = s.programs.iter().filter_map(|p| p.image.clone());
                    programs.chain(s.emulators.iter().filter_map(|e| e.image.clone()))
                })
                .filter(|name| crate::config::valid_tile_image_name(name))
                .collect()
        };
        self.tile_images.retain(|name, _| wanted.contains(name));
        let Some(dir) = store::tile_images_dir() else {
            return;
        };
        for name in wanted {
            if self.tile_images.contains_key(&name) {
                continue;
            }
            self.tile_images.insert(name.clone(), None);
            let (tx, ctx, path) = (
                self.tile_image_tx.clone(),
                self.ctx.clone(),
                dir.join(&name),
            );
            std::thread::spawn(move || {
                let _ = tx.send((name, pictures::load(&path, 512, 512)));
                ctx.request_repaint();
            });
        }
    }

    /// A program or emulator tile's own picture, once loaded.
    fn tile_image(&self, name: Option<&str>) -> Option<&egui::TextureHandle> {
        self.tile_images.get(name?)?.as_ref()
    }

    fn poll_background(&mut self) {
        self.sync_airplay();
        // Search indexes: built for new or changed folders (checked every few seconds).
        if self
            .search_synced
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.sync_search(false);
        }
        while let Ok(drives) = self.drives_rx.try_recv() {
            self.drives = drives;
            // The disc was taken out (or the tray opened) while it plays: the player would
            // hang on read errors and cover the screen, so stop it.
            let disc_in = self
                .drives
                .iter()
                .any(|r| matches!(&r.state, DriveState::Loaded(d) if d.kind == MediaKind::BluRay));
            // Scans of discs that aren't in the drive any more: end them (makemkvcon would
            // hang and keep the drive busy) and forget them, so the disc is read again
            // when it comes back. Finished scans stay (they are cached anyway).
            let loaded: Vec<String> = self
                .drives
                .iter()
                .filter_map(|r| match &r.state {
                    DriveState::Loaded(d) => Some(d.key(&r.device)),
                    _ => None,
                })
                .collect();
            self.scans.retain(|key, state| {
                let keep = matches!(state, ScanState::Done(_)) || loaded.contains(key);
                if !keep && let Some(cancel) = self.scan_cancel.remove(key) {
                    log::info!("disc {key} was taken out: stopping its scan");
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                keep
            });
            if !disc_in
                && let Screen::Playing {
                    child,
                    kind: PlayKind::Disc,
                    stopping: stopping @ None,
                    ..
                } = &mut self.screen
            {
                log::info!("the disc is gone: stopping the player");
                stop_child(child);
                *stopping = Some(Instant::now());
            }
        }
        while let Ok(event) = self.scan_rx.try_recv() {
            match event {
                ScanEvent::Progress(key, new) => {
                    if let Some(ScanState::Running {
                        progress,
                        phase_started,
                    }) = self.scans.get_mut(&key)
                    {
                        if progress.map(|p| p.phase) != Some(new.phase) {
                            *phase_started = Instant::now();
                        }
                        *progress = Some(new);
                    }
                }
                // Results of scans that were forgotten (disc taken out) are dropped.
                ScanEvent::Done(key, Ok(info)) => {
                    self.scan_cancel.remove(&key);
                    if let Some(state) = self.scans.get_mut(&key) {
                        *state = ScanState::Done(info);
                    }
                }
                ScanEvent::Done(key, Err(e)) => {
                    log::warn!("disc scan of {key} failed: {e}");
                    self.scan_cancel.remove(&key);
                    if let Some(state) = self.scans.get_mut(&key) {
                        *state = ScanState::Failed;
                    }
                }
            }
        }
        while let Ok((path, result)) = self.picture_rx.try_recv() {
            if let Screen::Picture(view) = &mut self.screen {
                view.receive(&self.ctx, &path, result);
            }
        }
        while let Ok(result) = self.eject_rx.try_recv() {
            self.screen = match result {
                Ok(()) => Screen::Home,
                Err(e) => message(e),
            };
        }
        // Folder availability (read-only metadata check), every 5 s.
        if self
            .folder_checked
            .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            let (config, _) = self.config();
            self.folder_ok = config
                .folders
                .iter()
                .map(|f| {
                    let ok = std::fs::metadata(&f.path).is_ok_and(|m| m.is_dir())
                        && std::fs::read_dir(&f.path).is_ok();
                    (f.id.clone(), ok)
                })
                .collect();
            self.folder_checked = Some(Instant::now());
            self.ctx.request_repaint_after(Duration::from_secs(5));
            let websites = self.all_websites();
            self.check_logos(&websites);
            self.check_tile_images();
        }
        while let Ok((name, result)) = self.tile_image_rx.try_recv() {
            if !self.tile_images.contains_key(&name) {
                continue; // no longer used
            }
            match result {
                Ok(p) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let texture = self.ctx.load_texture(
                        format!("tile-{name}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.tile_images.insert(name, Some(texture));
                }
                Err(e) => log::warn!("tile picture {name}: {e}"),
            }
        }
        while let Ok((id, modified, result)) = self.logo_rx.try_recv() {
            match result {
                Ok(p) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let texture = self.ctx.load_texture(
                        format!("logo-{id}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.logos.insert(id, (modified, Some(texture)));
                }
                Err(e) => {
                    log::warn!("logo of website {id}: {e}");
                    self.logos.insert(id, (modified, None));
                }
            }
        }
        // Every new Blu-ray: use the cached disc info, or start a MakeMKV scan.
        for report in &self.drives {
            if let DriveState::Loaded(d) = &report.state {
                let key = d.key(&report.device);
                if d.kind == MediaKind::BluRay && !self.scans.contains_key(&key) {
                    let cache_path = d.id().and_then(|id| store::disc_cache_path(&id));
                    if let Some(info) = cache_path.as_deref().and_then(store::load::<DiscInfo>) {
                        log::info!("disc info for {key} loaded from cache");
                        self.scans.insert(key, ScanState::Done(info));
                        continue;
                    }
                    self.scans.insert(key.clone(), ScanState::running());
                    player::stop_leftover_makemkv_servers();
                    log::info!("reading disc {key} with makemkvcon");
                    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    self.scan_cancel.insert(key.clone(), cancel.clone());
                    let (tx, device, ctx) = (
                        self.scan_tx.clone(),
                        report.device.clone(),
                        self.ctx.clone(),
                    );
                    std::thread::spawn(move || {
                        let result = makemkv::scan(&device, &cancel, |p| {
                            let _ = tx.send(ScanEvent::Progress(key.clone(), p));
                            ctx.request_repaint();
                        });
                        if let (Ok(info), Some(path)) = (&result, &cache_path)
                            && let Err(e) = store::save(path, info)
                        {
                            log::warn!("could not cache disc info: {e}");
                        }
                        let _ = tx.send(ScanEvent::Done(key, result));
                        ctx.request_repaint();
                    });
                }
            }
        }
        // Keep the estimated progress moving while a scan runs.
        if self.scans.values().any(|s| s.progress().is_some()) {
            self.ctx.request_repaint_after(Duration::from_millis(250));
        }
        let mut next = None;
        if let Screen::Playing {
            child,
            started,
            back,
            kind,
            stopping,
        } = &mut self.screen
        {
            match child.try_wait() {
                // The home button was held in the player / website window.
                Ok(Some(status)) if status.code() == Some(player::EXIT_GO_HOME) => {
                    next = Some(Screen::Home)
                }
                Ok(None) => {
                    if stopping.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                        log::warn!("player did not quit, killing it");
                        player::signal_group(child.id(), libc::SIGKILL);
                        let _ = child.kill();
                    }
                    self.ctx.request_repaint_after(Duration::from_millis(250));
                }
                // Stopped by the user: back without an error message.
                Ok(Some(_)) if stopping.is_some() => {
                    next = Some(back.take().map_or(Screen::Home, Screen::Browse))
                }
                Ok(Some(status))
                    if !status.success() && started.elapsed() < Duration::from_secs(10) =>
                {
                    let text = match kind {
                        PlayKind::Disc => tr!(
                            "The player stopped right away ({status}).\nIs MakeMKV installed and registered? See scripts/setup.sh.",
                            status = status
                        ),
                        PlayKind::File => {
                            tr!("This file could not be played ({status}).", status = status)
                        }
                        PlayKind::Tv => {
                            tr!("TV could not be started ({status}).", status = status)
                        }
                        PlayKind::Website => {
                            tr!(
                                "The website could not be opened ({status}).",
                                status = status
                            )
                        }
                        PlayKind::Program => {
                            tr!(
                                "This program stopped right away ({status}).",
                                status = status
                            )
                        }
                    };
                    next = Some(Screen::Message {
                        text,
                        back: back.take(),
                    });
                }
                Ok(Some(_)) => next = Some(back.take().map_or(Screen::Home, Screen::Browse)),
                Err(e) => {
                    next = Some(Screen::Message {
                        text: tr!("Lost track of the player: {error}", error = e),
                        back: back.take(),
                    })
                }
            }
        }
        if let Some(screen) = next {
            // A program's main process is gone; don't leave anything it started behind.
            if let Screen::Playing {
                kind: PlayKind::Program,
                child,
                ..
            } = &self.screen
            {
                let pid = child.id();
                std::thread::spawn(move || player::end_group(pid));
            }
            // A disc player is gone: its makemkvcon helper may still hold the drive.
            if matches!(
                self.screen,
                Screen::Playing {
                    kind: PlayKind::Disc,
                    ..
                }
            ) {
                player::stop_leftover_makemkv_servers();
            }
            self.screen = screen;
        }
        if let Screen::PreparingEmulator {
            job,
            emulator,
            fresh,
        } = &self.screen
        {
            match job.try_recv() {
                Ok(Ok(prepared)) => {
                    let (emulator, fresh) = (emulator.clone(), *fresh);
                    match prepared {
                        crate::emulator::Prepared::Dos(mounts) => {
                            self.start_dos(&emulator, &mounts)
                        }
                        crate::emulator::Prepared::Snes(rom) => {
                            self.start_snes(&emulator, &rom, fresh)
                        }
                    }
                }
                Ok(Err(text)) => self.screen = message(text),
                Err(mpsc::TryRecvError::Empty) => {
                    self.ctx.request_repaint_after(Duration::from_millis(200));
                }
                Err(mpsc::TryRecvError::Disconnected) => self.screen = Screen::Home,
            }
        }
        self.track_usage_and_limits();
        self.keep_player_in_front();
    }

    /// Count usage time and lock the media center when a limit is reached.
    ///
    /// Usage counts while something is open (not the home screen) or within 60 s after the
    /// last key press / click, so a media center left alone on the home screen doesn't use
    /// up the time.
    fn track_usage_and_limits(&mut self) {
        let now = chrono::Local::now();
        let input = self.ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::MouseWheel { .. }
                )
            })
        });
        if input {
            self.last_input = Instant::now();
        }
        // Long gaps (suspend, hung frame) don't count.
        let dt = self.last_tick.elapsed().as_secs_f64().min(5.0);
        self.last_tick = Instant::now();
        let active = self.lock.is_none()
            && (self.saver.is_none()
                || matches!(self.screen, Screen::Music(_) | Screen::Radio(_))
                || self.airplay.connected())
            && (!matches!(self.screen, Screen::Home)
                || self.airplay.connected()
                || self.last_input.elapsed() < Duration::from_secs(60));

        let (config, _) = self.config();
        // Another home screen (switched from the admin panel or on the TV): start on its
        // home screen.
        if config.screen_id != self.shown_screen {
            if !self.shown_screen.is_empty() {
                log::info!("home screen: {}", config.screen_id);
                self.go_home();
                self.focus = (0, 0);
                self.top_focus = None;
                self.row_scroll_x.clear();
                self.rows_scroll_y = 0.0;
                self.folder_checked = None; // its folders are checked right away
            }
            self.shown_screen = config.screen_id.clone();
        }
        let activity = self.current_activity(&config);
        self.stats.update(
            now.timestamp(),
            activity,
            &config.screen_id,
            config.statistics.enabled,
        );
        let mut tracker = self.tracker.lock().unwrap_or_else(|p| p.into_inner());
        // "Watch to the end": the video is over or was left (also by the home button, a
        // crash or a stop): lock now.
        let watching = matches!(
            self.screen,
            Screen::Playing {
                kind: PlayKind::File,
                ..
            }
        );
        if !watching && tracker.lock_when_done(&config.screen_id) {
            log::info!("the video allowed to the end is over: locking");
            tracker.video_done(&config.screen_id);
        }
        if active {
            self.usage_carry += dt;
            let whole = self.usage_carry.floor();
            if whole >= 1.0 {
                tracker.add_usage(&config.screen_id, now.date_naive(), whole as u64);
                self.usage_carry -= whole;
            }
        }
        let status = limits::evaluate(
            &config.limits,
            &tracker.situation(&config.screen_id),
            now.naive_local(),
        );
        tracker.status = status.clone();
        tracker.save_if_due();
        drop(tracker);

        match status {
            Status::Locked(reason) => match &mut self.lock {
                Some(view) => view.reason = reason,
                None => {
                    log::info!("locking: {}", limits::reason_text(&reason));
                    self.stop_everything();
                    let mut view = LockView::new(reason);
                    if self
                        .pin_switched
                        .take()
                        .is_some_and(|t| t.elapsed() < PIN_SWITCH_CARRIES)
                    {
                        view.pin_already_entered();
                    }
                    self.lock = Some(view);
                }
            },
            Status::Allowed { .. } => {
                if self.lock.take().is_some() {
                    log::info!("unlocked");
                }
            }
        }
        // Keep counting and checking even when nothing else repaints.
        self.ctx.request_repaint_after(Duration::from_secs(1));
    }

    /// Restart (asked by the admin panel): stop everything that plays, save the usage, then
    /// replace this process with the installed program (`exec`, so a kiosk session keeps
    /// running; the screen is dark for a moment). Returns only if that failed.
    fn restart(&mut self) {
        log::info!("restarting (asked by the admin panel)");
        self.stop_all_now();
        let error = exec_self();
        log::error!("restart failed: {error}");
        // In the kiosk session its loop starts us again; elsewhere keep running.
        if store::started_by_kiosk(std::path::Path::new("/proc"), std::process::id()) {
            log::error!("exiting, so the kiosk session starts the media center again");
            std::process::exit(1);
        }
    }

    /// Exit the media center (exit button / Ctrl+Q, after asking): in the kiosk session this
    /// ends the session, back to the login screen.
    fn exit_now(&mut self) {
        log::info!("exiting (exit button)");
        self.stop_all_now();
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Shut the computer down (power button held 8 s, or the menu; with a PIN, after it).
    fn shut_down(&mut self) {
        log::info!("shutting the computer down (power button)");
        self.stop_all_now();
        if let Err(e) = crate::power::power_off() {
            log::warn!("shutting down failed: {e}");
            self.screen = Screen::Message {
                text: tr!("The computer could not be shut down: {error}", error = e),
                back: None,
            };
        }
    }

    /// Standby (the exit menu): the computer sleeps; after waking up everything goes on
    /// (the time limits too; the time asleep isn't counted).
    fn standby(&mut self) {
        log::info!("going to standby (power button)");
        self.screen = Screen::Home;
        self.top_focus = None;
        if let Err(e) = crate::power::suspend() {
            log::warn!("standby failed: {e}");
            self.screen = Screen::Message {
                text: tr!("The computer could not go to standby: {error}", error = e),
                back: None,
            };
        }
    }

    /// Log out / shut down from the power button: with a PIN set, only after the PIN.
    fn power_action(&mut self, shutdown: bool, has_pin: bool) {
        self.top_focus = None;
        if has_pin {
            self.screen = Screen::Home;
            self.exit_view = Some(LockView::for_purpose(if shutdown {
                Purpose::ShutDown
            } else {
                Purpose::Exit
            }));
        } else if shutdown {
            self.shut_down();
        } else {
            self.exit_now();
        }
    }

    /// The remote's power key: shut down at once, like a TV remote (with a PIN, after it).
    /// Whatever plays stops first, because the PIN question is on our own window.
    fn remote_power_key(&mut self, has_pin: bool) {
        if has_pin {
            self.go_home();
            self.top_focus = None;
            self.exit_view = Some(LockView::for_purpose(Purpose::ShutDown));
        } else {
            self.shut_down();
        }
    }

    /// Is OK held down right now (Enter / Space, a learned key, or the remote's OK that only
    /// its input device reports)?
    fn ok_held(&self, ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            i.key_down(Key::Enter)
                || i.key_down(Key::Space)
                || self.remote_map.window_keys().any(|(name, action)| {
                    action == Action::Ok && Key::from_name(name).is_some_and(|k| i.key_down(k))
                })
        }) || self
            .remote_down
            .iter()
            .any(|c| self.remote_map.device_action(*c) == Some(Action::Ok))
    }

    /// Show another home screen (its settings, items and time limits apply from now on).
    fn switch_home_screen(&mut self, id: &str) {
        log::info!("switching to home screen {id} on the TV");
        self.tracker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .set_active(id);
        self.ctx.request_repaint();
    }

    /// Before restarting / exiting: end the screensaver, players and music (waiting for
    /// them, so none is left behind) and save the usage.
    fn stop_all_now(&mut self) {
        self.stats.finish(chrono::Local::now().timestamp());
        self.stop_screensaver();
        // A restart `exec`s: a UxPlay still running would keep the AirPlay ports.
        self.airplay.stop_now();
        match std::mem::replace(&mut self.screen, Screen::Home) {
            Screen::Playing { mut child, .. } => {
                stop_child(&mut child);
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = child.kill();
                let _ = child.wait();
                player::end_group(child.id());
            }
            Screen::Music(mut view) => view.player.stop(),
            Screen::Radio(mut view) => view.player.stop(),
            _ => {}
        }
        self.tracker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .save_now();
    }

    /// Time is up: stop players, music and websites, close viewers.
    fn stop_everything(&mut self) {
        match std::mem::replace(&mut self.screen, Screen::Home) {
            Screen::Playing {
                mut child,
                started,
                kind,
                stopping,
                ..
            } => {
                if stopping.is_none() {
                    stop_child(&mut child);
                }
                // Keep watching it until it has exited (killed after 2 s if needed).
                self.screen = Screen::Playing {
                    child,
                    started,
                    back: None,
                    kind,
                    stopping: Some(stopping.unwrap_or_else(Instant::now)),
                };
            }
            Screen::Music(mut view) => view.player.stop(),
            Screen::Radio(mut view) => view.player.stop(),
            _ => {}
        }
    }

    /// The PIN pad: the lock screen (`exit` false), or asking for the PIN to exit.
    fn lock_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
        exit: bool,
    ) {
        let (config, _) = self.config();
        let now = chrono::Local::now();
        let doubling = config.parental.pin_backoff_doubling;
        while let Ok(ok) = self.pin_rx.try_recv() {
            let mut tracker = self.tracker.lock().unwrap_or_else(|p| p.into_inner());
            if ok {
                tracker.pin_ok();
            } else {
                let wait = tracker.pin_wrong(now.timestamp(), doubling);
                log::info!("wrong PIN, waiting {wait} s");
            }
            drop(tracker);
            let view = if exit {
                &mut self.exit_view
            } else {
                &mut self.lock
            };
            if let Some(view) = view {
                view.pin_checked(ok);
            }
        }
        let info = LockInfo {
            has_pin: config.parental.pin_hash.is_some(),
            pin_length: config.parental.pin_length.map(usize::from),
            wait_secs: self
                .tracker
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pin_wait(now.timestamp()),
        };
        let slot = if exit {
            &mut self.exit_view
        } else {
            &mut self.lock
        };
        let Some(view) = slot else { return };
        let nav = Nav {
            enter: keys.enter,
            back: keys.back,
            up: keys.up,
            down: keys.down,
            left: keys.left,
            right: keys.right,
        };
        match view.show(ui, painter, screen_rect, s, &info, &nav) {
            LockAction::None => {}
            LockAction::CheckPin(pin) => match config.parental.pin_hash.clone() {
                Some(hash) => {
                    let (tx, ctx) = (self.pin_tx.clone(), self.ctx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::pin::verify(&pin, &hash));
                        ctx.request_repaint();
                    });
                }
                None => view.pin_checked(false),
            },
            LockAction::Unlock(minutes) => {
                log::info!("unlocked with the PIN ({minutes:?} minutes)");
                self.tracker
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .unlock(&config.screen_id, now, minutes);
                if config.statistics.enabled {
                    crate::stats::prune(config.statistics.keep_days);
                }
                self.lock = None;
            }
            LockAction::Confirmed(purpose) => {
                self.exit_view = None;
                match purpose {
                    Purpose::Exit => self.exit_now(),
                    Purpose::ShutDown => self.shut_down(),
                    Purpose::Switch { id, .. } => {
                        self.pin_switched = Some(Instant::now());
                        self.switch_home_screen(&id);
                    }
                }
            }
            LockAction::Cancel => self.exit_view = None,
        }
    }

    /// Countdown in the top-right corner during the last 5 minutes.
    fn paint_time_warning(&self, painter: &egui::Painter, screen_rect: Rect, s: f32) {
        let status = self
            .tracker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .status
            .clone();
        let Status::Allowed {
            remaining_secs: Some(left),
        } = status
        else {
            return;
        };
        if left > 5 * 60 {
            return;
        }
        // Countdown m:ss; refreshed several times a second so no second is skipped.
        self.ctx.request_repaint_after(Duration::from_millis(250));
        let left = left.max(0);
        let text = tr!(
            "Time left {time}",
            time = format!("{}:{:02}", left / 60, left % 60)
        );
        let font = FontId::proportional(30.0 * s);
        // Width from a fixed template, so the box doesn't change size every second.
        let size = painter
            .layout_no_wrap(
                tr!("Time left {time}", time = "0:00"),
                font.clone(),
                theme::text(),
            )
            .size();
        let box_size = size + Vec2::new(44.0 * s, 22.0 * s);
        let (config, _) = self.config();
        // Lock (always), exit (if power off is allowed), home screens (with more than one),
        // search (if on).
        let buttons = 1.0
            + f32::from(u8::from(config.power.enabled))
            + f32::from(u8::from(config.screens.len() > 1))
            + f32::from(u8::from(config.home.search))
            + f32::from(u8::from(self.airplay_installed));
        let rect = Rect::from_min_size(
            Pos2::new(
                // Left of the round buttons (margin 80, 76 wide, 24 apart).
                screen_rect.max.x - (80.0 + 100.0 * buttons) * s - box_size.x,
                screen_rect.min.y + 38.0 * s,
            ),
            box_size,
        );
        // Orange, red in the last minute.
        let color = if left <= 60 {
            Color32::from_rgb(0xd6, 0x3a, 0x3a)
        } else {
            Color32::from_rgb(0xd9, 0x7a, 0x1e)
        };
        painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0) as u8), color);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            font,
            theme::text(),
        );
    }

    /// While an external player (mpv/VLC) runs, keep our window at the bottom so the player
    /// is always visible in front of it (window managers may open it behind our fullscreen
    /// window). Afterwards: normal level and keyboard focus back to us.
    /// Run UxPlay while AirPlay is switched on and nothing is in the way: not over the lock
    /// screen (time up, locked), the exit PIN, a player, website or program, or the remote /
    /// gamepad setup.
    fn sync_airplay(&mut self) {
        let want = self.airplay_on
            && self.lock.is_none()
            && self.exit_view.is_none()
            && !matches!(
                self.screen,
                Screen::Playing { .. } | Screen::Calibrate(_) | Screen::PadSetup(_)
            );
        let name = crate::airplay::network_name(&self.config().0.home.title);
        let ctx = self.ctx.clone();
        self.airplay
            .ensure(want, &name, move || ctx.request_repaint());
        // The next client's music shows its card again.
        if !self.airplay.running() || !self.airplay.connected() {
            self.airplay_card_hidden = false;
            self.airplay_card_selected = 0;
            self.airplay_cover = None;
        }
    }

    /// The song playing over AirPlay, while UxPlay runs.
    fn airplay_track(&self) -> Option<crate::airplay::Track> {
        if !self.airplay.running() {
            return None;
        }
        self.airplay.state().playing().cloned()
    }

    /// Show the AirPlay song card over this screen? Over the menus only: not over games,
    /// the picture viewer, the search (it reads typing) or a menu that is open.
    fn airplay_card_shown(&self) -> bool {
        !self.airplay_card_hidden
            && matches!(
                self.screen,
                Screen::Home
                    | Screen::Browse(_)
                    | Screen::Favorites(_)
                    | Screen::Music(_)
                    | Screen::Radio(_)
            )
            && self.airplay_track().is_some()
    }

    /// The card with the song an iPhone (iPad, Mac) plays over AirPlay: cover, title,
    /// artist, album; "Hide" (Back too: the music goes on, the menus can be used) and
    /// "Turn AirPlay off". It takes all input while shown.
    fn airplay_card(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Some(track) = self.airplay_track() else {
            return;
        };
        let client = self.airplay.state().client;
        painter.rect_filled(screen_rect, 0.0, theme::scrim(170));
        // Clicks next to the card hide it, and never reach the screen below.
        let outside = ui.interact(
            screen_rect,
            ui.make_persistent_id("airplay-card-scrim"),
            Sense::click(),
        );
        let panel = Rect::from_center_size(screen_rect.center(), Vec2::new(1180.0 * s, 560.0 * s));
        let radius = CornerRadius::same((28.0 * s) as u8);
        theme::fill_box(painter, panel, radius, theme::tile());
        let on_panel = ui.interact(panel, ui.make_persistent_id("airplay-card"), Sense::click());

        // Cover (or a music note while there is none).
        let cover_rect =
            Rect::from_min_size(panel.min + Vec2::splat(60.0 * s), Vec2::splat(440.0 * s));
        match self.airplay.cover() {
            Some((serial, picture)) => {
                if self
                    .airplay_cover
                    .as_ref()
                    .is_none_or(|(n, _)| *n != serial)
                {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [picture.width, picture.height],
                        &picture.rgba,
                    );
                    let texture =
                        ui.ctx()
                            .load_texture("airplay-cover", image, egui::TextureOptions::LINEAR);
                    self.airplay_cover = Some((serial, texture));
                }
            }
            None => self.airplay_cover = None,
        }
        let cover_radius = CornerRadius::same((18.0 * s) as u8);
        if let Some((_, texture)) = &self.airplay_cover {
            let size = texture.size_vec2();
            let scale = (cover_rect.width() / size.x).min(cover_rect.height() / size.y);
            let rect = Rect::from_center_size(cover_rect.center(), size * scale);
            painter.add(
                egui::epaint::RectShape::filled(rect, cover_radius, Color32::WHITE).with_texture(
                    texture.id(),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                ),
            );
        } else {
            painter.rect_filled(cover_rect, cover_radius, theme::row());
            paint_entry_icon(painter, EntryKind::Audio, cover_rect.center(), 110.0 * s);
        }

        // Texts, right of the cover.
        let left = cover_rect.max.x + 60.0 * s;
        let width = panel.max.x - 60.0 * s - left;
        let mut y = panel.min.y + 80.0 * s;
        let mut line = |text: &str, size: f32, color: Color32, gap: f32| {
            let font = FontId::proportional(size * s);
            painter.text(
                Pos2::new(left, y),
                Align2::LEFT_TOP,
                fit_text(painter, text, &font, width),
                font,
                color,
            );
            y += (size + gap) * s;
        };
        let from = match &client {
            Some(name) => tr!("AirPlay from {name}", name = name),
            None => tr!("AirPlay").to_string(),
        };
        line(&from, 24.0, theme::text_dim(), 26.0);
        if let Some(title) = &track.title {
            line(title, 50.0, theme::text(), 22.0);
        }
        if let Some(artist) = &track.artist {
            line(artist, 34.0, theme::text(), 16.0);
        }
        if let Some(album) = &track.album {
            line(album, 28.0, theme::text_dim(), 16.0);
        }

        // Buttons: Hide, Turn AirPlay off.
        if keys.left || keys.up {
            self.airplay_card_selected = 0;
        }
        if keys.right || keys.down {
            self.airplay_card_selected = 1;
        }
        let labels = [tr!("Hide"), tr!("Turn AirPlay off")];
        let button_w = (width - 30.0 * s) / 2.0;
        let mut clicked = None;
        for (i, label) in labels.iter().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(
                    left + i as f32 * (button_w + 30.0 * s),
                    cover_rect.max.y - 90.0 * s,
                ),
                Vec2::new(button_w, 90.0 * s),
            );
            let selected = self.airplay_card_selected == i;
            let fill = if selected {
                theme::accent()
            } else {
                theme::row()
            };
            theme::fill_box(painter, rect, CornerRadius::same((14.0 * s) as u8), fill);
            let font = FontId::proportional(30.0 * s);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                fit_text(painter, label, &font, rect.width() - 30.0 * s),
                font,
                theme::on(selected),
            );
            let response = ui.interact(
                rect,
                ui.make_persistent_id(("airplay-card-button", i)),
                Sense::click(),
            );
            if response.hovered() {
                self.airplay_card_selected = i;
            }
            if response.clicked() {
                clicked = Some(i);
            }
        }
        painter.text(
            Pos2::new(panel.center().x, panel.max.y + 40.0 * s),
            Align2::CENTER_CENTER,
            tr!("Back: hide the card, the music keeps playing"),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );
        let _ = on_panel; // only there so clicks on the card don't count as outside
        let choice = clicked
            .or((keys.enter && !self.just_opened()).then_some(self.airplay_card_selected))
            .or((keys.back || outside.clicked()).then_some(0));
        match choice {
            Some(0) => {
                log::info!("AirPlay card hidden");
                self.airplay_card_hidden = true;
                self.wait_release = true;
            }
            Some(_) => {
                log::info!("AirPlay switched off (card)");
                self.airplay_on = false;
                self.wait_release = true;
                self.sync_airplay();
            }
            None => {}
        }
        self.ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn keep_player_in_front(&mut self) {
        let playing = matches!(self.screen, Screen::Playing { .. })
            || matches!(self.saver, Some(Saver::Aerial { .. }))
            || (self.airplay.connected() && self.airplay.state().mirroring);
        if playing == self.window_below_player {
            return;
        }
        self.window_below_player = playing;
        let level = if playing {
            egui::WindowLevel::AlwaysOnBottom
        } else {
            egui::WindowLevel::Normal
        };
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
        // No cursor of ours over the player. A Wayland compositor shows the image the
        // window under the pointer set last, until the pointer moves (cage tells the player
        // only then that it is under it), so ours stayed over the video. egui's own hiding
        // (`CursorIcon::None`) does nothing while it doesn't know where the pointer is
        // (after the remote's OK, or a player before), so tell the window directly.
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::CursorVisible(!playing));
        if !playing {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn bluray_tile(&self) -> BlurayTile {
        let tile = |available, title: &str, subtitle: &str| BlurayTile {
            available,
            title: title.into(),
            subtitle: subtitle.into(),
            device: None,
            disc_key: None,
            disc_id: None,
            progress: None,
        };
        let (config, error) = self.config();
        if !config.discs.enabled {
            return match error {
                Some(_) => tile(false, "Blu-ray", tr!("Settings could not be loaded")),
                None => tile(false, "Blu-ray", tr!("Discs are turned off")),
            };
        }
        if self.drives.is_empty() {
            return tile(false, "Blu-ray", tr!("No disc drive found"));
        }
        // Prefer a drive with a Blu-ray in it.
        let bd = self.drives.iter().find_map(|r| match &r.state {
            DriveState::Loaded(d) if d.kind == MediaKind::BluRay => Some((r, d)),
            _ => None,
        });
        if let Some((report, d)) = bd {
            let key = d.key(&report.device);
            let fallback = d
                .label
                .as_deref()
                .map(disc::pretty_label)
                .unwrap_or_else(|| "Blu-ray".into());
            let scan = self.scans.get(&key);
            let progress = scan.and_then(ScanState::progress);
            let (title, subtitle) = match (scan, progress) {
                (Some(ScanState::Done(info)), _) => {
                    (info.name.clone().unwrap_or(fallback), "Blu-ray".to_string())
                }
                (_, Some((label, _))) => (fallback, format!("{label}…")),
                _ => (fallback, "Blu-ray".to_string()),
            };
            return BlurayTile {
                available: true,
                title,
                subtitle,
                device: Some(report.device.clone()),
                disc_key: Some(key),
                disc_id: d.id(),
                progress: progress.map(|(_, f)| f),
            };
        }
        let state = &self.drives[0].state;
        match state {
            DriveState::Loaded(d) if d.kind == MediaKind::Dvd => {
                tile(false, "Blu-ray", tr!("DVDs are not supported yet"))
            }
            DriveState::Loaded(_) => tile(false, "Blu-ray", tr!("This disc is not a Blu-ray")),
            DriveState::NotReady => tile(false, "Blu-ray", tr!("Reading disc…")),
            DriveState::TrayOpen => tile(false, "Blu-ray", tr!("Tray is open")),
            DriveState::Empty => tile(false, "Blu-ray", tr!("Insert a Blu-ray")),
            DriveState::Error(e) => {
                log::debug!("drive error: {e}");
                tile(false, "Blu-ray", tr!("Drive not accessible"))
            }
        }
    }

    fn scan_done(&self, key: Option<&String>) -> bool {
        matches!(
            key.and_then(|k| self.scans.get(k)),
            Some(ScanState::Done(_) | ScanState::Failed)
        )
    }

    fn start(&mut self, mode: PlayMode, tile: &BlurayTile, start_secs: Option<f64>) {
        let Some(device) = &tile.device else { return };
        let (config, _) = self.config();
        // Re-check the settings: they may have changed while the menu was open.
        if !config.discs.enabled || (mode == PlayMode::DiscMenu && !config.discs.allow_disc_menu) {
            self.screen = Screen::Home;
            return;
        }
        let info = match tile.disc_key.as_ref().and_then(|k| self.scans.get(k)) {
            Some(ScanState::Done(info)) => Some(info),
            _ => None,
        };
        // Track the position (for "Resume") only for discs we can recognize again.
        let track = (mode == PlayMode::MainMovie)
            .then_some(tile.disc_id.clone())
            .flatten();
        let player_cache = store::prepare_player_cache();
        let socket = store::mpv_socket_path();
        if track.is_some() {
            store::remove(&socket); // stale socket from an earlier run
        }
        let options = MovieOptions {
            start_secs,
            ipc_socket: track.is_some().then_some(socket.as_path()),
            audio_languages: &config.discs.audio_languages,
            subtitle_languages: &config.discs.subtitle_languages,
            cache_dir: player_cache.as_deref(),
            audio_track: None,
            subtitle_track: None,
        };
        let mut cmd = player::command(mode, device, info, &options);
        log::info!("starting player: {cmd:?}");
        self.playing_activity = Some(Activity::new(
            Category::Disc,
            tile.title.clone(),
            match mode {
                PlayMode::DiscMenu => "disc menu",
                _ => "movie",
            },
        ));
        self.screen = match cmd.spawn() {
            Ok(child) => {
                if let Some(id) = track {
                    resume::spawn_monitor(socket, id);
                }
                Screen::Playing {
                    child,
                    started: Instant::now(),
                    back: None,
                    kind: PlayKind::Disc,
                    stopping: None,
                }
            }
            Err(e) => message(tr!(
                "Could not start the player ({player}): {error}.\nRun scripts/setup.sh to install it.",
                player = cmd.get_program().to_string_lossy(),
                error = e
            )),
        };
    }

    /// Open a file from the folder browser: pictures and music inside curator, videos
    /// with the same mpv setup as the disc's main movie.
    fn open_file(&mut self, browse: Browse, entry: Entry) {
        let same_kind: Vec<Entry> = browse
            .entries
            .iter()
            .filter(|e| e.kind == entry.kind)
            .cloned()
            .collect();
        let index = same_kind
            .iter()
            .position(|e| e.path == entry.path)
            .unwrap_or(0);
        self.screen = match entry.kind {
            EntryKind::Folder => Screen::Browse(browse),
            EntryKind::Image => {
                crate::favorites::opened(&browse.folder_id, &browse.sub, &entry.name);
                Screen::Picture(PictureView::new(browse, same_kind, index))
            }
            EntryKind::Audio => {
                let paths: Vec<PathBuf> = same_kind.iter().map(|e| e.path.clone()).collect();
                let root = self
                    .config()
                    .0
                    .folders
                    .iter()
                    .find(|f| f.id == browse.folder_id)
                    .map(|f| PathBuf::from(&f.path))
                    .unwrap_or_default();
                let ctx = self.ctx.clone();
                match AudioPlayer::start(&paths, index, move || ctx.request_repaint()) {
                    Ok(player) => Screen::Music(MusicView {
                        back: browse,
                        player,
                        tracks: same_kind,
                        start: index,
                        root,
                        cover: None,
                        cover_track: None,
                        cover_rx: None,
                        recorded: None,
                    }),
                    Err(e) => Screen::Message {
                        text: e,
                        back: Some(browse),
                    },
                }
            }
            EntryKind::Video => match resume::load(&resume::file_key(&entry.path)) {
                Some(position) => Screen::VideoChoose(Box::new(VideoMenu {
                    back: browse,
                    entry,
                    position: Some(position),
                    selected: 0,
                    tracks: None,
                })),
                None => {
                    self.start_video(browse, entry, None, None, None);
                    return;
                }
            },
        };
    }

    /// Long press on a video: its start options, with subtitles and audio tracks (read by
    /// mpv in a thread meanwhile).
    fn entry_options(&mut self, browse: Browse, entry: Entry) {
        self.screen = match entry.kind {
            EntryKind::Video => return self.video_options(browse, entry),
            EntryKind::Folder => Screen::Browse(browse),
            EntryKind::Audio | EntryKind::Image => Screen::FileMenu(Box::new(FileMenu {
                back: browse,
                entry,
                selected: 0,
            })),
        };
    }

    fn file_menu_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Screen::FileMenu(mut menu) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let items = file_items(menu.entry.kind);
        let last = items.len() - 1;
        if keys.prev() {
            menu.selected = menu.selected.saturating_sub(1);
        }
        if keys.next() {
            menu.selected = (menu.selected + 1).min(last);
        }
        menu.selected = menu.selected.min(last);
        let starred = menu.back.is_starred(&menu.back.sub, &menu.entry.name);
        let image = menu.entry.kind == EntryKind::Image;
        let menu_items: Vec<MenuItem> = items
            .iter()
            .map(|item| match item {
                FileItem::Open if image => MenuItem::new(tr!("Show picture"), ""),
                FileItem::Open => MenuItem::new(tr!("Play"), ""),
                FileItem::Slideshow => MenuItem::new(
                    tr!("Slideshow from here"),
                    tr!("The pictures of this folder one after the other"),
                ),
                FileItem::Favorite => favorite_item(starred),
                FileItem::Back => MenuItem::new(tr!("Back"), ""),
            })
            .collect();
        let title = menu.entry.name.clone();
        let clicked = paint_menu(
            ui,
            painter,
            screen_rect,
            s,
            &title,
            &menu_items,
            menu.selected,
        )
        .filter(|_| !self.just_opened());
        let chosen = clicked
            .or(keys.enter.then_some(menu.selected))
            .map(|i| items[i]);
        if keys.back {
            self.screen = Screen::Browse(menu.back);
            return;
        }
        match chosen {
            Some(FileItem::Open) => {
                let FileMenu { back, entry, .. } = *menu;
                self.open_file(back, entry);
            }
            Some(FileItem::Slideshow) => {
                let FileMenu { back, entry, .. } = *menu;
                self.open_file(back, entry);
                let settings = self.config().0.slideshow;
                if let Screen::Picture(view) = &mut self.screen {
                    view.set_slideshow(Some(settings));
                }
            }
            Some(FileItem::Favorite) => {
                let sub = menu.back.sub.clone();
                menu.back.toggle_star(&sub, &menu.entry);
                self.favorites_tile = None;
                self.screen = Screen::FileMenu(menu);
            }
            Some(FileItem::Back) => self.screen = Screen::Browse(menu.back),
            None => self.screen = Screen::FileMenu(menu),
        }
    }

    fn video_options(&mut self, browse: Browse, entry: Entry) {
        let (config, _) = self.config();
        let (tx, rx) = mpsc::channel();
        let (file, ctx) = (entry.path.clone(), self.ctx.clone());
        let audio = config.discs.audio_languages.clone();
        let subtitles = config.discs.subtitle_languages.clone();
        std::thread::spawn(move || {
            let result = match store::prepare_player_cache() {
                Some(cache) => crate::tracks::probe(&file, &audio, &subtitles, &cache),
                None => Err("no cache directory".into()),
            };
            if let Err(e) = &result {
                log::warn!("could not read the tracks of {}: {e}", file.display());
            }
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.screen = Screen::VideoChoose(Box::new(VideoMenu {
            position: resume::load(&resume::file_key(&entry.path)),
            back: browse,
            entry,
            selected: 0,
            tracks: Some(TrackChoice {
                probe: Some(rx),
                list: Vec::new(),
                duration: None,
                audio: None,
                subtitle: None,
                picking: None,
            }),
        }));
    }

    /// Open a website in the locked-down browser window (`curator-web`).
    /// TV: `channels[index]` fullscreen; mpv switches to the others itself.
    fn open_tv(&mut self, channels: &[&'static Channel], index: usize) {
        let Some(channel) = channels.get(index) else {
            return;
        };
        let (config, _) = self.config();
        let Some(cache) = store::prepare_player_cache() else {
            self.screen = message(tr!("Could not start TV: no folder for the player's files"));
            return;
        };
        let script = crate::broadcast::tv_script(
            channels,
            index,
            tr!("Can't be played right now.  ↑ ↓: other channel   Esc: back"),
        );
        let script = match crate::broadcast::write_tv_script(&cache, &script) {
            Ok(path) => path,
            Err(e) => {
                self.screen = message(tr!("Could not start TV: {error}", error = e));
                return;
            }
        };
        let socket = store::mpv_socket_path();
        store::remove(&socket); // stale socket from an earlier run
        let options = MovieOptions {
            start_secs: None,
            ipc_socket: Some(&socket),
            audio_languages: &config.discs.audio_languages,
            subtitle_languages: &config.discs.subtitle_languages,
            cache_dir: Some(&cache),
            audio_track: None,
            subtitle_track: None,
        };
        let mut cmd = player::tv_command(&channel.url, &channel.name, &script, &options);
        log::info!("TV {}: {cmd:?}", channel.id);
        self.playing_activity = Some(Activity::new(Category::Tv, channel.name.clone(), ""));
        self.screen = match cmd.spawn() {
            Ok(child) => {
                self.tv_title = Some(crate::broadcast::watch_title(socket));
                Screen::Playing {
                    child,
                    started: Instant::now(),
                    back: None,
                    kind: PlayKind::Tv,
                    stopping: None,
                }
            }
            Err(e) => message(tr!("Could not start the player (mpv): {error}", error = e)),
        };
    }

    /// Radio: `stations[index]` on the radio screen.
    fn open_radio(&mut self, stations: Vec<&'static Channel>, index: usize) {
        let Some(station) = stations.get(index) else {
            return;
        };
        let ctx = self.ctx.clone();
        self.screen = match AudioPlayer::start_stream(&station.url, move || ctx.request_repaint()) {
            Ok(player) => Screen::Radio(Box::new(RadioView {
                stations,
                index,
                player,
            })),
            Err(e) => message(e),
        };
    }

    /// A TV or radio logo as a texture (decoded once).
    fn channel_logo(
        &mut self,
        ctx: &egui::Context,
        kind: ChannelKind,
        id: &str,
    ) -> Option<egui::TextureHandle> {
        if let Some(logo) = self.channel_logos.get(&(kind, id.to_string())) {
            return logo.clone();
        }
        let logo = crate::broadcast::decode_logo(kind, id).map(|logo| {
            let image =
                egui::ColorImage::from_rgba_unmultiplied([logo.width, logo.height], &logo.rgba);
            ctx.load_texture(format!("channel-{id}"), image, egui::TextureOptions::LINEAR)
        });
        self.channel_logos
            .insert((kind, id.to_string()), logo.clone());
        logo
    }

    fn open_website(&mut self, site: &crate::config::WebsiteSettings) {
        let Some(helper) = self.web_helper.clone() else {
            return;
        };
        let rules = match sites::rules_for(&site.url, site.allow_subdomains) {
            Ok(rules) => rules,
            Err(e) => {
                self.screen = message(tr!("This website can't be opened: {error}", error = e));
                return;
            }
        };
        let mut cmd = std::process::Command::new(helper);
        cmd.arg("--url")
            .arg(&site.url)
            .arg("--title")
            .arg(&site.name)
            .arg("--lang")
            .arg(crate::i18n::current().code());
        for rule in &rules {
            cmd.arg("--allow").arg(rule.to_arg());
        }
        if let Some(dir) = store::web_data_dir() {
            cmd.arg("--data-dir").arg(dir);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null());
        log::info!("opening website {}: {cmd:?}", site.id);
        self.playing_activity = Some(Activity::new(
            Category::Website,
            site.name.clone(),
            website_domain(site),
        ));
        self.screen = match cmd.spawn() {
            Ok(child) => Screen::Playing {
                child,
                started: Instant::now(),
                back: None,
                kind: PlayKind::Website,
                stopping: None,
            },
            Err(e) => message(tr!("Could not open the website: {error}", error = e)),
        };
    }

    /// Long press on an emulator game: continue or restart?
    fn emulator_options(&mut self, emulator: &crate::config::EmulatorSettings) {
        use crate::config::EmulatorSystem;
        let data = store::emulator_data_dir();
        let can_continue = match (emulator.system, data, store::emulator_library_dir()) {
            (EmulatorSystem::Snes, Some(data), Some(library)) => {
                emulator.snes.resume
                    && crate::emulator::snes_auto_state(
                        &emulator.snes.rom,
                        &library,
                        &data.join("snes/roms"),
                        &data.join("snes/saves"),
                    )
                    .is_file()
            }
            (EmulatorSystem::Dos, Some(data), _) => {
                emulator.dos.keep_saves
                    && crate::emulator::dos_copy_exists(&data.join("dos").join(&emulator.id))
            }
            _ => false,
        };
        self.screen = Screen::EmulatorChoose {
            emulator: Box::new(emulator.clone()),
            selected: 0,
            can_continue,
        };
    }

    /// Start an emulator game once its files are in our folder (in a thread: copying can
    /// take a while). `fresh` ("Restart game"): SNES without its save state, DOS from a
    /// new copy.
    fn open_emulator(&mut self, emulator: &crate::config::EmulatorSettings, fresh: bool) {
        use crate::config::EmulatorSystem;
        use crate::emulator::{self as emu, Prepared};
        let (Some(data), Some(library)) =
            (store::emulator_data_dir(), store::emulator_library_dir())
        else {
            self.screen = message(tr!(
                "The emulator could not be prepared: {error}",
                error = "no data directory"
            ));
            return;
        };
        let (tx, job) = mpsc::channel();
        let (settings, ctx) = (emulator.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = match settings.system {
                EmulatorSystem::Dos => emu::prepare_dos(
                    &settings.dos.drives,
                    &data.join("dos").join(&settings.id),
                    settings.dos.keep_saves && !fresh,
                )
                .map(Prepared::Dos),
                EmulatorSystem::Snes => {
                    emu::prepare_snes(&settings.snes.rom, &library, &data.join("snes/roms"))
                        .map(Prepared::Snes)
                }
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.screen = Screen::PreparingEmulator {
            job,
            emulator: Box::new(emulator.clone()),
            fresh,
        };
    }

    /// The copy is ready: DOSBox starts here, on the UI thread (the parent-death signal is
    /// tied to the thread that starts it).
    fn start_dos(
        &mut self,
        emulator: &crate::config::EmulatorSettings,
        mounts: &[crate::emulator::Mount],
    ) {
        let written = store::emulator_cache_dir()
            .ok_or_else(|| std::io::Error::other("no cache directory"))
            .and_then(|dir| {
                std::fs::create_dir_all(dir.join("capture"))?;
                let conf = dir.join(format!("{}.conf", emulator.id));
                let text = crate::emulator::dosbox_conf(&emulator.dos, mounts, &dir);
                std::fs::write(&conf, text)?;
                Ok(conf)
            });
        match written {
            Ok(conf) => {
                self.run_emulator(emulator, crate::emulator::dosbox_command(&conf), "DOSBox")
            }
            Err(e) => {
                self.screen = message(tr!(
                    "The emulator could not be prepared: {error}",
                    error = e
                ))
            }
        }
    }

    fn start_snes(
        &mut self,
        emulator: &crate::config::EmulatorSettings,
        rom: &std::path::Path,
        fresh: bool,
    ) {
        use crate::emulator as emu;
        let Some(core) = emu::find_core() else {
            self.screen = message(tr!(
                "{name} is not installed. Run scripts/setup.sh on this computer.",
                name = "Snes9x"
            ));
            return;
        };
        let (Some(data), Some(cache)) = (store::emulator_data_dir(), store::emulator_cache_dir())
        else {
            self.screen = message(tr!(
                "The emulator could not be prepared: {error}",
                error = "no data directory"
            ));
            return;
        };
        let dirs = emu::RetroArchDirs {
            core_dir: core.parent().map(PathBuf::from).unwrap_or_default(),
            data: data.join("snes"),
            cache: cache.join("snes"),
        };
        let shader = emu::shader_path(emulator.snes.filter);
        let cfg = dirs.cache.join(format!("{}.cfg", emulator.id));
        let text = emu::retroarch_cfg(&emulator.snes, &dirs, shader.is_some(), !fresh);
        let written = ["saves", "system"]
            .iter()
            .map(|d| dirs.data.join(d))
            .chain(
                ["screenshots", "tmp", "playlists"]
                    .iter()
                    .map(|d| dirs.cache.join(d)),
            )
            .try_for_each(std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&cfg, text))
            .and_then(|()| {
                emu::write_autoconfig(
                    &dirs.cache.join(emu::AUTOCONFIG_DIR),
                    emu::stock_autoconfig().as_deref(),
                    &crate::pad_setup::active_profiles(),
                )
            });
        if let Err(e) = written {
            self.screen = message(tr!(
                "The emulator could not be prepared: {error}",
                error = e
            ));
            return;
        }
        let cmd = emu::retroarch_command(&cfg, &core, shader.as_deref(), rom);
        self.run_emulator(emulator, cmd, "RetroArch");
    }

    fn run_emulator(
        &mut self,
        emulator: &crate::config::EmulatorSettings,
        mut cmd: std::process::Command,
        tool: &str,
    ) {
        log::info!("starting emulator {}: {cmd:?}", emulator.id);
        self.playing_activity = Some(Activity::new(
            Category::Emulator,
            emulator.name.clone(),
            tool.to_string(),
        ));
        self.screen = match cmd.spawn() {
            Ok(child) => Screen::Playing {
                child,
                started: Instant::now(),
                back: None,
                kind: PlayKind::Program,
                stopping: None,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => message(tr!(
                "{name} is not installed. Run scripts/setup.sh on this computer.",
                name = tool
            )),
            Err(e) => message(tr!(
                "Could not start {name}: {error}",
                name = emulator.name,
                error = e
            )),
        };
    }

    /// Start a registered program; the "Playing" screen supervises it like a player.
    fn open_program(&mut self, program: &crate::config::ProgramSettings) {
        let mut cmd = player::program_command(program, self.screen_px);
        log::info!("starting program {}: {cmd:?}", program.id);
        self.playing_activity = Some(Activity::new(
            Category::Program,
            program.name.clone(),
            String::new(),
        ));
        self.screen = match cmd.spawn() {
            Ok(child) => Screen::Playing {
                child,
                started: Instant::now(),
                back: None,
                kind: PlayKind::Program,
                stopping: None,
            },
            Err(e) => message(tr!(
                "Could not start {name}: {error}",
                name = program.name,
                error = e
            )),
        };
    }

    /// Play a video file like the disc's main movie: languages, resume tracking, no writes.
    /// "Watch to the end, then lock" (no PIN needed): unlock for the rest of the video +
    /// `usage::WATCH_EXTRA_SECS` and lock as soon as it isn't playing any more
    /// (`track_usage_and_limits`).
    fn watch_to_end(&mut self) {
        let Screen::VideoChoose(menu) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let VideoMenu {
            back,
            entry,
            position,
            tracks,
            ..
        } = *menu;
        let Some(t) = tracks else { return };
        let Some(duration) = t.duration else { return };
        self.start_video(back, entry, position, t.audio, t.subtitle);
        if matches!(self.screen, Screen::Playing { .. }) {
            let secs = crate::usage::watch_to_end_secs(duration, position);
            let screen_id = self.config().0.screen_id;
            log::info!("watching to the end: {secs} s allowed, then locked");
            self.tracker
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .watch_to_end(&screen_id, chrono::Local::now(), secs);
        }
    }

    /// `audio_track` / `subtitle_track`: chosen in the start options.
    fn start_video(
        &mut self,
        browse: Browse,
        entry: Entry,
        start_secs: Option<f64>,
        audio_track: Option<crate::tracks::Pick>,
        subtitle_track: Option<crate::tracks::Pick>,
    ) {
        let (config, _) = self.config();
        let cache = store::prepare_player_cache();
        let socket = store::mpv_socket_path();
        store::remove(&socket); // stale socket from an earlier run
        let options = MovieOptions {
            start_secs,
            ipc_socket: Some(&socket),
            audio_languages: &config.discs.audio_languages,
            subtitle_languages: &config.discs.subtitle_languages,
            cache_dir: cache.as_deref(),
            audio_track,
            subtitle_track,
        };
        let mut cmd = player::video_file_command(&entry.path, &options);
        log::info!("playing {}: {cmd:?}", entry.path.display());
        let folder = config
            .folders
            .iter()
            .find(|f| f.id == browse.folder_id)
            .map_or_else(|| browse.folder_id.clone(), |f| f.name.clone());
        let mut detail = browse.sub.join("/");
        if !detail.is_empty() {
            detail.push('/');
        }
        detail.push_str(&entry.name);
        self.playing_activity = Some(Activity::new(Category::Video, folder, detail));
        self.screen = match cmd.spawn() {
            Ok(child) => {
                resume::spawn_monitor(socket.clone(), resume::file_key(&entry.path));
                crate::favorites::opened(&browse.folder_id, &browse.sub, &entry.name);
                if remembers_files(&config, &browse.folder_id) {
                    recent::record(
                        &browse.folder_id,
                        &browse.sub,
                        &entry.name,
                        recent::Kind::Video,
                    );
                }
                Screen::Playing {
                    child,
                    started: Instant::now(),
                    back: Some(select(browse, &entry.path)),
                    kind: PlayKind::File,
                    stopping: None,
                }
            }
            Err(e) => Screen::Message {
                text: tr!("Could not start the player (mpv): {error}", error = e),
                back: Some(browse),
            },
        };
    }
}

impl App {
    /// Remember which remote buttons are down.
    fn note_remote_events(&mut self, events: &[remote::KeyEvent]) {
        for e in events {
            match e.value {
                0 => {
                    self.remote_down.remove(&e.code);
                }
                _ => {
                    self.remote_down.insert(e.code);
                    self.last_input = Instant::now();
                }
            }
        }
    }

    /// A program has the focus and keeps its keys, so return / home come from the device.
    /// (Not in the first second: that press may have been meant for the menu.)
    fn close_program_by_remote(&mut self, events: &[remote::KeyEvent]) {
        if matches!(
            &self.screen,
            Screen::Playing {
                kind: PlayKind::Program,
                stopping: None,
                started,
                ..
            } if started.elapsed() >= Duration::from_secs(1)
        ) && events
            .iter()
            .any(|e| e.value == 1 && self.remote_map.closes_program(e.code))
        {
            log::info!("closing the program (remote)");
            self.go_home();
        }
        // A mirrored screen: UxPlay's window has the keys, so the remote's return / home
        // button or Esc (read from its device) ends it.
        if self.airplay.connected()
            && self.airplay.state().mirroring
            && events
                .iter()
                .any(|e| e.value == 1 && self.remote_map.ends_mirroring(e.code))
        {
            log::info!("ending AirPlay mirroring (remote)");
            self.airplay.stop();
        }
    }

    fn take_pad_events(&mut self) -> Vec<remote::PadEvent> {
        let events: Vec<remote::PadEvent> = self.inputs.pads.try_iter().collect();
        for e in &events {
            self.pads.apply(e.clone());
        }
        events
    }

    /// Select + start held for a moment closes a program.
    fn close_program_by_pad(&mut self) {
        let program_runs = matches!(
            self.screen,
            Screen::Playing {
                kind: PlayKind::Program,
                stopping: None,
                ..
            }
        );
        if program_runs && self.pads.select_and_start_held() {
            let since = *self.pad_close_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= crate::gamepad::CLOSE_COMBO_HOLD {
                log::info!("closing the program (gamepad)");
                self.pad_close_since = None;
                self.go_home();
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(50));
            }
        } else {
            self.pad_close_since = None;
        }
    }

    /// Bring the search indexes in line with the config: the folders of every home screen
    /// with search on. `force`: build them all again (admin panel).
    fn sync_search(&mut self, force: bool) {
        self.search_synced = Some(Instant::now());
        let wanted: Vec<(String, crate::search::Signature)> = {
            let state = self.config.lock().unwrap_or_else(|p| p.into_inner());
            state
                .config
                .home_screens
                .iter()
                .filter(|s| s.home.search)
                .flat_map(|s| s.folders.iter())
                .map(|f| (f.id.clone(), f.into()))
                .collect()
        };
        self.indexer.sync(&wanted, force);
    }

    /// What the admin panel asked for.
    fn handle_requests(&mut self) {
        let requests: Vec<UiRequest> = self.inputs.requests.try_iter().collect();
        if requests.contains(&UiRequest::Reindex) {
            log::info!("rebuilding the search indexes (admin panel)");
            self.sync_search(true);
        }
        if requests.contains(&UiRequest::Restart) {
            self.restart();
        }
        if requests.contains(&UiRequest::CalibrateRemote) {
            self.calibrate_requested = true;
            self.go_home();
        }
        if requests.contains(&UiRequest::CalibrateGamepad) {
            self.pad_setup_requested = true;
            self.go_home();
        }
    }

    /// A player, game or website covers our window, so `ui` isn't called (the compositor
    /// sends no frames to it). What must go on anyway: noticing that it ended, usage and
    /// time limits (`poll_background`), and everything that can end it.
    fn while_covered(&mut self) {
        self.poll_background();
        let remote_events: Vec<remote::KeyEvent> = self.inputs.remote.try_iter().collect();
        self.note_remote_events(&remote_events);
        self.close_program_by_remote(&remote_events);
        self.take_pad_events();
        let _ = self.pads.frame();
        self.close_program_by_pad();
        self.handle_requests();
        self.track_home_hold(self.device_home_held());
        self.volume_keys(false, Vec::new(), &remote_events);
        self.ctx.request_repaint_after(Duration::from_millis(100));
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // UxPlay's mirrored screen covers our window too: without this its remote buttons
        // were never read (`ui` doesn't run while covered).
        let in_front = matches!(self.screen, Screen::Playing { .. })
            || matches!(self.saver, Some(Saver::Aerial { .. }))
            || (self.airplay.connected() && self.airplay.state().mirroring);
        if in_front && self.last_ui_frame.elapsed() >= COVERED_AFTER {
            self.while_covered();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // The language follows the config (also after a reload).
        crate::i18n::set(crate::i18n::Lang::from_setting(
            &self.config().0.home.language,
        ));
        self.last_ui_frame = Instant::now();
        self.poll_background();
        let ctx = ui.ctx().clone();
        let screen_rect = ui.max_rect();
        let s = (screen_rect.height() / 1080.0).max(0.5); // scale factor
        let painter = ui.painter().clone();
        self.paint_background(&ctx, &painter, screen_rect);

        let mut keys = Keys::read(&ctx);
        // A screen that just opened ignores OK and clicks for a moment: the press that opened
        // it (its release, a key repeat) must not choose something on it.
        let kind = std::mem::discriminant(&self.screen);
        if kind != self.screen_kind {
            self.screen_kind = kind;
            self.screen_since = Instant::now();
            self.hold = None;
        }
        // Media keys the desktop grabbed and passed on via MPRIS (Cinnamon, GNOME, KDE, …).
        let desktop_media: Vec<MediaCommand> = self.media_rx.try_iter().collect();
        keys.media.extend(&desktop_media);
        for (name, action) in self.remote_map.window_keys() {
            if Key::from_name(name).is_some_and(|k| ctx.input(|i| i.key_pressed(k))) {
                keys.apply(action);
            }
        }
        let remote_events: Vec<remote::KeyEvent> = self.inputs.remote.try_iter().collect();
        self.note_remote_events(&remote_events);
        self.close_program_by_remote(&remote_events);
        // Gamepads: menu navigation while the media center itself is in front (not over a
        // player or website); the game reads them itself.
        let pad_events = self.take_pad_events();
        let pad_activity = !pad_events.is_empty();
        let nav = self.pads.frame();
        self.close_program_by_pad();
        if ctx.input(|i| i.focused)
            && !matches!(
                self.screen,
                Screen::Pong(_)
                    | Screen::Bricks(_)
                    | Screen::Blocks(_)
                    | Screen::Dodger(_)
                    | Screen::PadSetup(_)
            )
        {
            keys.up |= nav.up;
            keys.down |= nav.down;
            keys.left |= nav.left;
            keys.right |= nav.right;
            keys.enter |= nav.enter || nav.pause;
            keys.back |= nav.back;
        }
        self.handle_requests();
        self.mpris.set_status(match &self.screen {
            Screen::Music(view) if view.player.state().paused => PlayStatus::Paused,
            Screen::Music(_) => PlayStatus::Playing,
            Screen::Radio(view) if view.player.state().paused => PlayStatus::Paused,
            Screen::Radio(_) => PlayStatus::Playing,
            Screen::Playing { kind, .. } if kind.is_media() => PlayStatus::Playing,
            _ => PlayStatus::Stopped,
        });
        let (power_enabled, pin_set) = {
            let (config, _) = self.config();
            (config.power.enabled, config.parental.pin_hash.is_some())
        };
        if power_enabled {
            // Ctrl+Q: like the exit button (asks first; with a PIN, the PIN).
            if keys.quit && matches!(self.screen, Screen::Home) {
                self.screen = Screen::ConfirmExit { selected: 3 };
            }
            if remote_events
                .iter()
                .any(|e| e.code == remote::KEY_POWER && e.value == 1)
                && crate::power::remote_key_acts(
                    power_enabled,
                    self.lock.is_some(),
                    matches!(self.screen, Screen::Calibrate(_) | Screen::PadSetup(_)),
                )
            {
                self.remote_power_key(pin_set);
            }
        } else {
            // Switched off in the admin panel while something of it was open.
            self.power_hold = Default::default();
            if self.exit_view.as_ref().is_some_and(LockView::is_for_power) {
                self.exit_view = None;
            }
            if matches!(self.screen, Screen::ConfirmExit { .. }) {
                self.screen = Screen::Home;
            }
        }

        // Buttons only the device reports (e.g. OK = KEY_SELECT), while our window is in
        // front (not while a player or website is, or the desktop is used in development).
        if ctx.input(|i| i.focused) {
            for e in &remote_events {
                let repeat_ok = e.value == 2;
                if (e.value == 1 || repeat_ok)
                    && let Some(action) = self.remote_map.device_action(e.code)
                    && action.volume().is_none() // see App::volume_keys
                    && (!repeat_ok
                        || matches!(
                            action,
                            Action::Up | Action::Down | Action::Left | Action::Right
                        ))
                {
                    keys.apply(action);
                }
            }
        }
        self.ok_held = self.read_ok_held(&ctx);
        if self.wait_release {
            // The menu a long press opened counts as just opened until OK is let go (its
            // release and key repeats must not choose anything).
            self.screen_since = Instant::now();
            self.wait_release = self.ok_held;
        }
        // Any input (also a remote button only the device reports) ends the screensaver and
        // does nothing else.
        if self.just_opened() {
            keys.enter = false;
            ctx.request_repaint_after(JUST_OPENED);
        }
        let activity = !desktop_media.is_empty()
            || pad_activity
            || remote_events.iter().any(|e| e.value == 1)
            || ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key { pressed: true, .. }
                            | egui::Event::PointerButton { pressed: true, .. }
                            | egui::Event::PointerMoved(_)
                            | egui::Event::MouseWheel { .. }
                            | egui::Event::Touch { .. }
                    )
                })
            });
        if self.screensaver(&painter, screen_rect, s, activity) {
            return;
        }
        let focused = ctx.input(|i| i.focused);
        self.volume_keys(focused, keys.volume.clone(), &remote_events);
        self.paint_volume(ui, screen_rect, s);

        if self.lock.is_some() {
            self.lock_screen(ui, &painter, screen_rect, s, &keys, false);
            return;
        }
        if self.exit_view.is_some() {
            self.lock_screen(ui, &painter, screen_rect, s, &keys, true);
            return;
        }
        self.home_button(ui, screen_rect, s);
        if self.calibrate_requested && matches!(self.screen, Screen::Home) {
            self.calibrate_requested = false;
            self.screen = Screen::Calibrate(Box::new(CalibrateView {
                calibration: Calibration::new(Instant::now()),
                done: None,
            }));
        }
        if self.pad_setup_requested && matches!(self.screen, Screen::Home) {
            self.pad_setup_requested = false;
            self.screen = Screen::PadSetup(Box::new(PadSetupView {
                setup: crate::pad_setup::PadSetup::new(Instant::now()),
                done: None,
            }));
        }
        if matches!(self.screen, Screen::PadSetup(_)) {
            let any_remote_press = remote_events.iter().any(|e| e.value == 1);
            self.pad_setup_screen(
                &painter,
                screen_rect,
                s,
                &pad_events,
                keys.back,
                any_remote_press,
            );
            return;
        }
        if matches!(self.screen, Screen::Calibrate(_)) {
            self.calibrate_screen(
                &ctx,
                &painter,
                screen_rect,
                s,
                &remote_events,
                &desktop_media,
            );
            return;
        }

        self.hide_cursor_in_games(&ctx);
        // A player starting (or our window seen behind it): no cursor, like in mpv (also
        // `keep_player_in_front`; a frame that set the default icon would show it again).
        if matches!(&self.screen, Screen::Playing { .. }) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }

        // The AirPlay song card takes the input; the screen below is drawn without any.
        let card = self.airplay_card_shown();
        let card_keys = Keys::default();
        let all_keys = keys;
        let keys = if card { &card_keys } else { &all_keys };
        match self.screen {
            Screen::Browse(_) => self.browse_screen(ui, &painter, screen_rect, s, keys),
            Screen::Picture(_) => self.picture_screen(ui, &painter, screen_rect, s, keys),
            Screen::Music(_) => self.music_screen(ui, &painter, screen_rect, s, keys),
            Screen::Radio(_) => self.radio_screen(ui, &painter, screen_rect, s, keys),
            Screen::VideoChoose(_) => self.video_choose_screen(ui, &painter, screen_rect, s, keys),
            Screen::Search(_) => self.search_screen(ui, &painter, screen_rect, s, keys),
            Screen::Favorites(_) => self.favorites_screen(ui, &painter, screen_rect, s, keys),
            Screen::FileMenu(_) => self.file_menu_screen(ui, &painter, screen_rect, s, keys),
            Screen::Pong(_) => self.pong_screen(ui, &painter, screen_rect, s, keys, nav),
            Screen::Bricks(_) => self.bricks_screen(ui, &painter, screen_rect, s, keys, nav),
            Screen::Blocks(_) => self.blocks_screen(ui, &painter, screen_rect, s, keys, nav),
            Screen::Dodger(_) => self.dodger_screen(ui, &painter, screen_rect, s, keys, nav),
            _ => self.home_screen(ui, &painter, screen_rect, s, keys),
        }
        if card {
            self.airplay_card(ui, &painter, screen_rect, s, &all_keys);
        }
        self.paint_time_warning(&painter, screen_rect, s);
    }
}

impl App {
    fn home_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let ctx = ui.ctx().clone();
        let (config, _) = self.config();
        let folders = &config.folders;
        let margin = 80.0 * s;
        let tile_size = Vec2::new(340.0 * s, 380.0 * s);
        let gap = 40.0 * s;
        let home = matches!(self.screen, Screen::Home);

        let websites = &config.websites;
        let tv = crate::broadcast::selected(ChannelKind::Tv, &config.tv);
        let radio = crate::broadcast::selected(ChannelKind::Radio, &config.radio);
        let mut rows = vec![RowKind::Discs];
        if !folders.is_empty() {
            rows.push(RowKind::Folders);
        }
        if !tv.is_empty() {
            rows.push(RowKind::Tv);
        }
        if !radio.is_empty() {
            rows.push(RowKind::Radio);
        }
        if !websites.is_empty() {
            rows.push(RowKind::Websites);
        }
        let pong = &config.games.pong;
        let games = game_tiles(&config.games);
        if !games.is_empty() {
            rows.push(RowKind::Games);
        }
        let emulators = &config.emulators;
        if !emulators.is_empty() {
            rows.push(RowKind::Emulators);
        }
        let programs = &config.programs;
        if !programs.is_empty() {
            rows.push(RowKind::Programs);
        }
        // The "Favorites" tile: first in the folders row, once something is starred.
        let folder_ids: Vec<String> = folders.iter().map(|f| f.id.clone()).collect();
        if self
            .favorites_tile
            .as_ref()
            .is_none_or(|(ids, _)| *ids != folder_ids)
        {
            let ids: Vec<&str> = folder_ids.iter().map(String::as_str).collect();
            let count = crate::favorites::Favorites::load()
                .list(&ids, &crate::favorites::Filter::default())
                .len();
            self.favorites_tile = Some((folder_ids, count));
        }
        let favorites_count = self.favorites_tile.as_ref().map_or(0, |(_, n)| *n);
        let fav = usize::from(favorites_count > 0);
        let row_len = |kind: RowKind| match kind {
            RowKind::Discs => 1,
            RowKind::Folders => fav + folders.len(),
            RowKind::Websites => websites.len(),
            RowKind::Games => games.len(),
            RowKind::Programs => programs.len(),
            RowKind::Emulators => emulators.len(),
            RowKind::Tv => tv.len(),
            RowKind::Radio => radio.len(),
        };

        // The buttons at the top right ("up" from the top row), left to right: home screens
        // (only with more than one), exit, and lock (always; without a PIN, only the admin
        // panel unlocks again, which the lock screen says).
        let has_pin = config.parental.pin_hash.is_some();
        let several = config.screens.len() > 1;
        let buttons: Vec<TopButton> = [
            config.home.search.then_some(TopButton::Search),
            self.airplay_installed.then_some(TopButton::AirPlay),
            several.then_some(TopButton::Screens),
            config.power.enabled.then_some(TopButton::Exit),
            Some(TopButton::Lock),
        ]
        .into_iter()
        .flatten()
        .collect();
        if self.top_focus.is_some_and(|b| !buttons.contains(&b)) {
            self.top_focus = buttons.last().copied();
        }
        if home && let Some(focused) = self.top_focus {
            let at = buttons.iter().position(|b| *b == focused).unwrap_or(0);
            if keys.down {
                self.top_focus = None;
            } else if keys.left && at > 0 {
                self.top_focus = Some(buttons[at - 1]);
            } else if keys.right && at + 1 < buttons.len() {
                self.top_focus = Some(buttons[at + 1]);
            }
        } else if home && keys.up && self.focus.0 == 0 {
            self.top_focus = buttons.last().copied();
        } else if home {
            let (mut row, mut col) = self.focus;
            if keys.up && row > 0 {
                row -= 1;
            }
            if keys.down && row + 1 < rows.len() {
                row += 1;
            }
            row = row.min(rows.len() - 1);
            if keys.left {
                col = col.saturating_sub(1);
            }
            if keys.right {
                col += 1;
            }
            col = col.min(row_len(rows[row]) - 1);
            self.focus = (row, col);
        }

        // Vertical layout: rows scroll so that the focused row is fully visible.
        let top = 115.0 * s;
        let row_h = 65.0 * s + tile_size.y + 30.0 * s;
        let focused_y = self.focus.0 as f32 * row_h;
        let visible_h = screen_rect.height() - top;
        if focused_y < self.rows_scroll_y {
            self.rows_scroll_y = focused_y;
        } else if focused_y + row_h > self.rows_scroll_y + visible_h {
            self.rows_scroll_y = focused_y + row_h - visible_h;
        }
        let scroll_y = ctx.animate_value_with_time(
            ui.make_persistent_id("rows-scroll"),
            self.rows_scroll_y,
            0.2,
        );
        let painter = &painter.with_clip_rect(Rect::from_min_max(
            Pos2::new(screen_rect.min.x, screen_rect.min.y + top - 10.0 * s),
            screen_rect.max,
        ));

        // Header (above the scrolling rows)
        if config.home.show_title {
            let font = FontId::proportional(34.0 * s);
            ui.painter().text(
                screen_rect.min + Vec2::new(margin, 50.0 * s),
                Align2::LEFT_TOP,
                fit_text(
                    painter,
                    &config.home.title,
                    &font,
                    screen_rect.width() - 2.0 * margin,
                ),
                font,
                theme::text_dim(),
            );
        }

        let tile = self.bluray_tile();
        let mut activate = None;
        // The focused tile (for a long press's progress).
        let mut focused_rect = None;
        let step = tile_size.x + gap;
        let visible_w = screen_rect.width() - 2.0 * margin;
        for (r, &kind) in rows.iter().enumerate() {
            let y = top + r as f32 * row_h - scroll_y;
            if y > screen_rect.height() || y + row_h < 0.0 {
                continue;
            }
            let label = match kind {
                RowKind::Discs => tr!("Discs"),
                RowKind::Folders => tr!("Folders"),
                RowKind::Websites => tr!("Websites"),
                RowKind::Games => tr!("Games"),
                RowKind::Programs => tr!("Programs"),
                RowKind::Emulators => tr!("Emulators"),
                RowKind::Tv => tr!("TV"),
                RowKind::Radio => tr!("Radio"),
            };
            painter.text(
                screen_rect.min + Vec2::new(margin, y),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(38.0 * s),
                theme::text(),
            );
            // Horizontal scroll: keep the focused tile on screen.
            let sx = self.row_scroll_x.entry(kind as usize).or_insert(0.0);
            if self.focus.0 == r {
                let left = self.focus.1 as f32 * step;
                let right = left + tile_size.x;
                if left < *sx {
                    *sx = left;
                } else if right > *sx + visible_w {
                    *sx = right - visible_w;
                }
            }
            let sx = *sx;
            for i in 0..row_len(kind) {
                let x = margin + i as f32 * step - sx;
                if x + tile_size.x < 0.0 || x > screen_rect.width() {
                    continue;
                }
                let rect =
                    Rect::from_min_size(screen_rect.min + Vec2::new(x, y + 65.0 * s), tile_size);
                let id = ui.make_persistent_id(("tile", kind as usize, i));
                let response = ui.interact(rect, id, Sense::click());
                let focus = ctx.animate_bool_with_time(
                    ui.make_persistent_id(("focus", kind as usize, i)),
                    home && self.top_focus.is_none() && self.focus == (r, i),
                    0.15,
                );
                match kind {
                    RowKind::Discs => paint_bluray_tile(painter, rect, s, &tile, focus),
                    RowKind::Folders if i < fav => paint_favorites_tile(
                        painter,
                        rect,
                        s,
                        &tr!("{n} starred", n = favorites_count),
                        focus,
                    ),
                    RowKind::Folders => {
                        let folder = &folders[i - fav];
                        let available = self.folder_ok.get(&folder.id).copied().unwrap_or(false);
                        let subtitle = if available {
                            folder_kinds(folder)
                        } else {
                            tr!("Not available").into()
                        };
                        paint_folder_tile(
                            painter,
                            rect,
                            s,
                            &folder.name,
                            &subtitle,
                            available,
                            focus,
                        );
                    }
                    RowKind::Websites => {
                        let site = &websites[i];
                        let available = self.web_helper.is_some();
                        let subtitle = if available {
                            website_domain(site)
                        } else {
                            tr!("Not installed").into()
                        };
                        let logo = site
                            .show_logo
                            .then(|| self.logos.get(&site.id).and_then(|(_, t)| t.as_ref()))
                            .flatten();
                        let tile = WebsiteTile {
                            title: &site.name,
                            subtitle: &subtitle,
                            available,
                            logo,
                        };
                        paint_website_tile(painter, rect, s, &tile, focus);
                    }
                    RowKind::Games => match games[i] {
                        GameTile::Pong => paint_pong_tile(painter, rect, s, focus),
                        GameTile::Bricks => paint_bricks_tile(painter, rect, s, focus),
                        GameTile::Blocks => paint_blocks_tile(painter, rect, s, focus),
                        GameTile::Dodger => paint_dodger_tile(painter, rect, s, focus),
                    },
                    RowKind::Programs => paint_program_tile(
                        painter,
                        rect,
                        s,
                        &programs[i].name,
                        programs[i].icon,
                        self.tile_image(programs[i].image.as_deref()),
                        focus,
                    ),
                    RowKind::Tv | RowKind::Radio => {
                        let (channel_kind, channel) = if kind == RowKind::Tv {
                            (ChannelKind::Tv, tv[i])
                        } else {
                            (ChannelKind::Radio, radio[i])
                        };
                        let logo = self.channel_logo(&ctx, channel_kind, &channel.id);
                        paint_channel_tile(
                            painter,
                            rect,
                            s,
                            channel_kind,
                            channel,
                            logo.as_ref(),
                            focus,
                        );
                    }
                    RowKind::Emulators => {
                        use crate::config::{EmulatorSystem, ProgramIcon};
                        let icon = match emulators[i].system {
                            EmulatorSystem::Dos => ProgramIcon::Computer,
                            EmulatorSystem::Snes => ProgramIcon::Gamepad,
                        };
                        let image = self.tile_image(emulators[i].image.as_deref());
                        paint_program_tile(painter, rect, s, &emulators[i].name, icon, image, focus)
                    }
                }
                // Emulator games have start options (long press): they start on release.
                if kind == RowKind::Emulators {
                    if home
                        && !self.just_opened()
                        && response.contains_pointer()
                        && ctx.input(|i| i.pointer.primary_pressed())
                    {
                        self.focus = (r, i);
                        self.top_focus = None;
                        self.start_hold(HoldTarget::Tile(r, i));
                    }
                } else if home && response.clicked() {
                    self.focus = (r, i);
                    activate = Some((r, i));
                }
                if self.focus == (r, i) {
                    focused_rect = Some(rect);
                }
            }
        }

        let size = 76.0 * s;
        let button = |right: f32| {
            Rect::from_min_size(
                Pos2::new(
                    screen_rect.max.x - margin - right - size,
                    screen_rect.min.y + 34.0 * s,
                ),
                Vec2::splat(size),
            )
        };
        // Right to left: lock, exit, home screens, AirPlay, search.
        let slot = |b: TopButton| {
            let at = buttons.iter().position(|x| *x == b).unwrap_or(0);
            (size + 24.0 * s) * (buttons.len() - 1 - at) as f32
        };
        if config.home.search {
            let rect = button(slot(TopButton::Search));
            let response =
                ui.interact(rect, ui.make_persistent_id("search-button"), Sense::click());
            let focused = home && (self.top_focus == Some(TopButton::Search) || response.hovered());
            paint_search_button(ui.painter(), rect, focused, s);
            if home
                && (response.clicked() || (self.top_focus == Some(TopButton::Search) && keys.enter))
            {
                self.top_focus = None;
                self.screen = Screen::Search(Box::new(SearchView::new()));
                self.ctx.request_repaint();
                return;
            }
        }
        if self.airplay_installed {
            let rect = button(slot(TopButton::AirPlay));
            let response = ui.interact(
                rect,
                ui.make_persistent_id("airplay-button"),
                Sense::click(),
            );
            let focused =
                home && (self.top_focus == Some(TopButton::AirPlay) || response.hovered());
            let problem = self.airplay.state().problem;
            paint_airplay_button(ui.painter(), rect, focused, self.airplay_on, s);
            if focused || response.hovered() {
                let playing = self.airplay_track();
                let text = match (&problem, self.airplay_on) {
                    _ if playing.is_some() && self.airplay_card_hidden => tr!(
                        "AirPlay: “{title}” is playing (OK: show)",
                        title = playing
                            .as_ref()
                            .and_then(|t| t.title.clone().or_else(|| t.artist.clone()))
                            .unwrap_or_default()
                    ),
                    (Some(_), true) => tr!("AirPlay can't start (see the log)").to_string(),
                    (_, true) => tr!(
                        "AirPlay on: “{name}” can be chosen on an iPhone, iPad or Mac",
                        name = crate::airplay::network_name(&config.home.title)
                    ),
                    (_, false) => tr!("AirPlay off").to_string(),
                };
                let font = FontId::proportional(22.0 * s);
                ui.painter().text(
                    Pos2::new(rect.max.x, rect.max.y + 14.0 * s),
                    Align2::RIGHT_TOP,
                    text,
                    font,
                    theme::text_dim(),
                );
            }
            if home
                && (response.clicked()
                    || (self.top_focus == Some(TopButton::AirPlay) && keys.enter))
            {
                if self.airplay_card_hidden && self.airplay_track().is_some() {
                    // While music plays: show its card again (it has "Turn AirPlay off").
                    self.airplay_card_hidden = false;
                    self.airplay_card_selected = 0;
                    self.screen_since = Instant::now();
                    self.ctx.request_repaint();
                    return;
                }
                self.airplay_on = !self.airplay_on;
                log::info!(
                    "AirPlay switched {}",
                    if self.airplay_on { "on" } else { "off" }
                );
                self.sync_airplay();
                self.ctx.request_repaint();
            }
        }
        if several {
            let rect = button(slot(TopButton::Screens));
            let response = ui.interact(
                rect,
                ui.make_persistent_id("screens-button"),
                Sense::click(),
            );
            let focused =
                home && (self.top_focus == Some(TopButton::Screens) || response.hovered());
            paint_screens_button(ui.painter(), rect, focused, s);
            if home
                && (response.clicked()
                    || (self.top_focus == Some(TopButton::Screens) && keys.enter))
            {
                let current = config
                    .screens
                    .iter()
                    .position(|(id, ..)| *id == config.screen_id)
                    .unwrap_or(0);
                self.screen = Screen::SwitchHome { selected: current };
                self.ctx.request_repaint();
                return;
            }
        }
        if config.power.enabled {
            let rect = button(slot(TopButton::Exit));
            let response = ui.interact(rect, ui.make_persistent_id("exit-button"), Sense::click());
            let focused = home && (self.top_focus == Some(TopButton::Exit) || response.hovered());
            paint_power_button(ui.painter(), rect, focused, s);
            // Short press: ask; held 3 s: log out; held 8 s: shut down.
            let down = home
                && ((self.top_focus == Some(TopButton::Exit) && self.ok_held(&ctx))
                    || response.is_pointer_button_down_on());
            match self.power_hold.update(down, Instant::now()) {
                crate::power::Hold::Nothing => {}
                crate::power::Hold::Holding(held) => {
                    paint_power_hold(&ctx, ui, rect, screen_rect, s, held);
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
                crate::power::Hold::Ask => {
                    self.screen = Screen::ConfirmExit { selected: 3 };
                    self.ctx.request_repaint();
                    return;
                }
                crate::power::Hold::LogOut => {
                    self.power_action(false, has_pin);
                    return;
                }
                crate::power::Hold::ShutDown => {
                    self.power_action(true, has_pin);
                    return;
                }
            }
        }
        {
            let rect = button(0.0);
            let response = ui.interact(rect, ui.make_persistent_id("lock-button"), Sense::click());
            let focused = home && (self.top_focus == Some(TopButton::Lock) || response.hovered());
            paint_lock_button(ui.painter(), rect, focused, s);
            let pressed = response.clicked()
                || (home && self.top_focus == Some(TopButton::Lock) && keys.enter);
            if home && pressed {
                log::info!("locked with the lock button");
                self.top_focus = None;
                self.tracker
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .lock(&config.screen_id);
                self.ctx.request_repaint();
                return;
            }
        }

        if home && keys.enter && self.top_focus.is_none() {
            if rows.get(self.focus.0) == Some(&RowKind::Emulators) {
                self.start_hold(HoldTarget::Tile(self.focus.0, self.focus.1));
            } else {
                activate = Some(self.focus);
            }
        }
        let current = (home && self.top_focus.is_none())
            .then_some(HoldTarget::Tile(self.focus.0, self.focus.1));
        match self.follow_hold(current) {
            Some(Outcome::Short(HoldTarget::Tile(row, col))) => activate = Some((row, col)),
            Some(Outcome::Long(HoldTarget::Tile(row, col))) => {
                if rows.get(row) == Some(&RowKind::Emulators)
                    && let Some(emulator) = emulators.get(col)
                {
                    self.emulator_options(emulator);
                    ctx.request_repaint();
                    return;
                }
            }
            Some(Outcome::Holding(progress)) => {
                if let Some(rect) = focused_rect {
                    paint_hold_progress(painter, rect, s, progress);
                }
            }
            _ => {}
        }
        if let Some((row, col)) = activate {
            match rows.get(row) {
                Some(RowKind::Discs) if tile.available => {
                    self.screen = Screen::Choose {
                        selected: 0,
                        resume: tile.disc_id.as_deref().and_then(resume::load),
                    };
                }
                Some(RowKind::Folders) if col < fav => {
                    self.screen = Screen::Favorites(Box::new(FavoritesView::new()));
                }
                Some(RowKind::Folders) => {
                    if let Some(folder) = folders.get(col - fav)
                        && self.folder_ok.get(&folder.id).copied().unwrap_or(false)
                    {
                        self.screen = Screen::Browse(Browse::open(folder, Vec::new(), None));
                    }
                }
                Some(RowKind::Websites) => {
                    if let Some(site) = websites.get(col) {
                        self.open_website(site);
                    }
                }
                Some(RowKind::Tv) => self.open_tv(&tv, col),
                Some(RowKind::Radio) => self.open_radio(radio.clone(), col),
                Some(RowKind::Emulators) => {
                    if let Some(emulator) = emulators.get(col) {
                        self.open_emulator(emulator, false);
                    }
                }
                Some(RowKind::Programs) => {
                    if let Some(program) = programs.get(col) {
                        self.open_program(program);
                    }
                }
                Some(RowKind::Games) => {
                    self.pong_tick = Instant::now();
                    match games.get(col) {
                        Some(GameTile::Pong) => {
                            let seed = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(1, |d| d.as_nanos() as u64);
                            log::info!("starting Ping Pong");
                            self.screen = Screen::Pong(Box::new(PongView::new(
                                pong.computer_level,
                                pong.points_to_win,
                                seed,
                            )));
                        }
                        Some(GameTile::Bricks) => {
                            log::info!("starting Brick Breaker");
                            let b = &config.games.bricks;
                            self.screen = Screen::Bricks(Box::new(crate::bricks::BricksView::new(
                                b.lives, b.sound,
                            )));
                        }
                        Some(GameTile::Dodger) => {
                            let seed = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(1, |d| d.as_nanos() as u64);
                            log::info!("starting Star Dodger");
                            self.screen = Screen::Dodger(Box::new(crate::dodger::DodgerView::new(
                                seed,
                                config.games.dodger.sound,
                                config.games.dodger.music,
                            )));
                        }
                        Some(GameTile::Blocks) => {
                            log::info!("starting Block Stacker");
                            let b = &config.games.blocks;
                            let seed = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(1, |d| d.as_nanos() as u64);
                            self.screen = Screen::Blocks(Box::new(crate::blocks::BlocksView::new(
                                b.start_level,
                                b.sound,
                                seed,
                            )));
                        }
                        None => {}
                    }
                }
                _ => {}
            }
            // The click / OK that opened something must not also act on it (e.g. pick
            // the first of the disc's start options): the new screen starts next frame.
            if !matches!(self.screen, Screen::Home) {
                ctx.request_repaint();
                return;
            }
        }

        // Overlays
        match &self.screen {
            Screen::Home
            | Screen::Calibrate(_)
            | Screen::PadSetup(_)
            | Screen::Browse(_)
            | Screen::Picture(_)
            | Screen::Music(_)
            | Screen::Radio(_)
            | Screen::Pong(_)
            | Screen::Bricks(_)
            | Screen::Blocks(_)
            | Screen::Dodger(_)
            | Screen::Search(_)
            | Screen::Favorites(_)
            | Screen::FileMenu(_)
            | Screen::VideoChoose(_) => {}
            Screen::EmulatorChoose {
                emulator,
                selected,
                can_continue,
            } => {
                use crate::config::EmulatorSystem;
                let dos = emulator.system == EmulatorSystem::Dos;
                // `Some(fresh)`: start it; `None`: back.
                let mut actions: Vec<(MenuItem, Option<bool>)> = Vec::new();
                if *can_continue {
                    actions.push((
                        MenuItem::new(
                            tr!("Continue game"),
                            if dos {
                                tr!("With what was saved in the game")
                            } else {
                                tr!("Goes on where you stopped")
                            },
                        ),
                        Some(false),
                    ));
                    actions.push((
                        MenuItem::new(
                            tr!("Restart game"),
                            if dos {
                                tr!("A fresh copy of the game: what was saved in it is lost")
                            } else {
                                tr!("From the beginning; the game's own saves stay")
                            },
                        ),
                        Some(true),
                    ));
                } else {
                    actions.push((MenuItem::new(tr!("Start game"), ""), Some(false)));
                }
                actions.push((MenuItem::new(tr!("Back"), ""), None));
                let mut selected = (*selected).min(actions.len() - 1);
                if keys.prev() {
                    selected = selected.saturating_sub(1);
                }
                if keys.next() {
                    selected = (selected + 1).min(actions.len() - 1);
                }
                let items: Vec<MenuItem> = actions.iter().map(|(item, _)| item.clone()).collect();
                let clicked = paint_menu(
                    ui,
                    painter,
                    screen_rect,
                    s,
                    &emulator.name,
                    &items,
                    selected,
                )
                .filter(|_| !self.just_opened());
                let emulator = emulator.clone();
                let can_continue = *can_continue;
                match clicked.or(keys.enter.then_some(selected)) {
                    _ if keys.back => self.screen = Screen::Home,
                    Some(i) => match actions[i].1 {
                        Some(fresh) => self.open_emulator(&emulator, fresh),
                        None => self.screen = Screen::Home,
                    },
                    None => {
                        self.screen = Screen::EmulatorChoose {
                            emulator,
                            selected,
                            can_continue,
                        }
                    }
                }
            }
            Screen::SwitchHome { selected } => {
                let count = config.screens.len() + 1;
                let mut selected = (*selected).min(count - 1);
                if keys.prev() {
                    selected = selected.saturating_sub(1);
                }
                if keys.next() {
                    selected = (selected + 1).min(count - 1);
                }
                let mut items: Vec<MenuItem> = config
                    .screens
                    .iter()
                    .map(|(id, name, default)| {
                        let mark = if *default { "★ " } else { "" };
                        let hint = if *id == config.screen_id {
                            tr!("Shown now")
                        } else {
                            ""
                        };
                        MenuItem::new(format!("{mark}{name}"), hint)
                    })
                    .collect();
                items.push(MenuItem::new(tr!("Cancel"), ""));
                let clicked = paint_menu(
                    ui,
                    painter,
                    screen_rect,
                    s,
                    tr!("Home screens"),
                    &items,
                    selected,
                )
                .filter(|_| !self.just_opened());
                match clicked.or(keys.enter.then_some(selected)) {
                    _ if keys.back => self.screen = Screen::Home,
                    Some(i) if i < config.screens.len() => {
                        let (id, name, _) = config.screens[i].clone();
                        self.screen = Screen::Home;
                        self.top_focus = None;
                        if id != config.screen_id {
                            if has_pin {
                                // Only a parent may switch.
                                self.exit_view =
                                    Some(LockView::for_purpose(Purpose::Switch { id, name }));
                            } else {
                                self.switch_home_screen(&id);
                            }
                        }
                    }
                    Some(_) => self.screen = Screen::Home,
                    None => self.screen = Screen::SwitchHome { selected },
                }
            }
            Screen::ConfirmExit { selected } => {
                let mut selected = *selected;
                if keys.prev() {
                    selected = selected.saturating_sub(1);
                }
                if keys.next() {
                    selected = (selected + 1).min(3);
                }
                let items = [
                    MenuItem::new(
                        tr!("Standby"),
                        tr!("Saves power; a button or the power button wakes it up"),
                    ),
                    MenuItem::new(
                        tr!("Exit"),
                        tr!("Ends the media center and goes back to the login screen"),
                    ),
                    MenuItem::new(
                        tr!("Shut down the computer"),
                        tr!("Tip: hold the power button for 8 seconds"),
                    ),
                    MenuItem::new(tr!("Cancel"), ""),
                ];
                let clicked = paint_menu(
                    ui,
                    painter,
                    screen_rect,
                    s,
                    tr!("Exit the media center?"),
                    &items,
                    selected,
                )
                .filter(|_| !self.just_opened());
                match clicked.or(keys.enter.then_some(selected)) {
                    _ if keys.back => self.screen = Screen::Home,
                    // Standby without the PIN (nothing is unlocked by it); with a PIN, only a
                    // parent may leave or shut down.
                    Some(0) => self.standby(),
                    Some(1) => self.power_action(false, has_pin),
                    Some(2) => self.power_action(true, has_pin),
                    Some(_) => self.screen = Screen::Home,
                    None => self.screen = Screen::ConfirmExit { selected },
                }
            }
            Screen::Choose { selected, resume } => {
                let (mut selected, resume) = (*selected, *resume);
                let list = choices(resume, config.discs.allow_disc_menu);
                if keys.prev() {
                    selected = selected.saturating_sub(1);
                }
                if keys.next() {
                    selected = (selected + 1).min(list.len() - 1);
                }
                let scan_ready = self.scan_done(tile.disc_key.as_ref());
                let clicked = paint_chooser(
                    ui,
                    painter,
                    screen_rect,
                    s,
                    &tile,
                    &list,
                    selected,
                    scan_ready,
                );
                let clicked = clicked.filter(|_| !self.just_opened());
                let activated = clicked.or(keys.enter.then_some(selected));
                self.screen = Screen::Choose { selected, resume };
                if keys.back || !tile.available {
                    self.screen = Screen::Home;
                } else if let Some(i) = activated {
                    match list[i] {
                        // The main movie needs the scan result (which playlist to play).
                        Choice::Resume(_) | Choice::MainMovie if !scan_ready => {}
                        Choice::Resume(pos) => self.start(PlayMode::MainMovie, &tile, Some(pos)),
                        Choice::MainMovie => self.start(PlayMode::MainMovie, &tile, None),
                        Choice::DiscMenu => self.start(PlayMode::DiscMenu, &tile, None),
                        Choice::Eject => {
                            if let Some(device) = tile.device.clone() {
                                let (tx, ctx) = (self.eject_tx.clone(), ctx.clone());
                                std::thread::spawn(move || {
                                    player::stop_leftover_makemkv_servers();
                                    let _ = tx.send(disc::eject(&device));
                                    ctx.request_repaint();
                                });
                                self.screen = Screen::Ejecting;
                            }
                        }
                        Choice::Back => self.screen = Screen::Home,
                    }
                }
            }
            Screen::Ejecting => {
                paint_overlay(
                    painter,
                    screen_rect,
                    s,
                    tr!("Ejecting…"),
                    tr!("The tray opens in a moment."),
                );
            }
            Screen::Playing {
                stopping,
                started,
                kind,
                ..
            } => {
                // Ignore input for a moment after starting: the click / OK press that opened
                // the player (or website) must not stop it again right away.
                let settled = started.elapsed() > Duration::from_millis(1000);
                let stop_now = settled
                    && stopping.is_none()
                    && (keys.back
                        || keys.media(MediaCommand::Stop)
                        || ctx.input(|i| i.pointer.any_click()));
                // Media keys for the video (mpv; nothing happens for VLC or websites).
                if stopping.is_none() && kind.is_media() {
                    for command in &keys.media {
                        if *kind == PlayKind::Tv {
                            player::mpv_tv_key(&store::mpv_socket_path(), *command);
                        } else {
                            player::mpv_media_key(&store::mpv_socket_path(), *command);
                        }
                    }
                }
                let body = if stopping.is_some() {
                    tr!("Stopping…")
                } else {
                    tr!("Esc / Back: stop")
                };
                paint_overlay(painter, screen_rect, s, tr!("Playing…"), body);
                if stop_now
                    && let Screen::Playing {
                        stopping, child, ..
                    } = &mut self.screen
                {
                    stop_child(child);
                    *stopping = Some(Instant::now());
                }
            }
            Screen::PreparingEmulator { emulator, .. } => {
                paint_overlay(
                    painter,
                    screen_rect,
                    s,
                    emulator.name.as_str(),
                    tr!("Preparing the game…"),
                );
                if keys.back {
                    self.screen = Screen::Home;
                }
            }
            Screen::Message { text, .. } => {
                paint_overlay(painter, screen_rect, s, tr!("Something went wrong"), text);
                if keys.enter || keys.back || ctx.input(|i| i.pointer.any_click()) {
                    let Screen::Message { back, .. } =
                        std::mem::replace(&mut self.screen, Screen::Home)
                    else {
                        unreachable!("matched Screen::Message above")
                    };
                    self.screen = back.map_or(Screen::Home, Screen::Browse);
                }
            }
        }
    }

    fn browse_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Screen::Browse(mut b) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let (config, _) = self.config();
        // The folder may have been removed by the admin in the meantime.
        let Some(folder) = config.folders.iter().find(|f| f.id == b.folder_id) else {
            return; // back to the home screen
        };
        let margin = 80.0 * s;
        let top = 170.0 * s;
        let row_h = 78.0 * s;
        let visible = (((screen_rect.height() - top - 80.0 * s) / row_h).floor() as usize).max(1);
        let n = b.entries.len();
        // Selectable: the entries, then the recently played files.
        let total = n + b.recent.len();

        // Navigation
        // Mouse wheel: one notch moves the selection by one entry.
        let wheel: f32 = ui.ctx().input(|i| {
            i.events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } => delta.y,
                    _ => 0.0,
                })
                .sum()
        });
        if (keys.up || wheel > 0.0) && b.selected > 0 {
            b.selected -= 1;
        }
        if (keys.down || wheel < 0.0) && b.selected + 1 < total {
            b.selected += 1;
        }
        if keys.page_up {
            b.selected = b.selected.saturating_sub(visible);
        }
        if keys.page_down && total > 0 {
            b.selected = (b.selected + visible).min(total - 1);
        }

        // Header: folder name › subfolders
        let mut crumbs = vec![folder.name.as_str()];
        crumbs.extend(b.sub.iter().map(String::as_str));
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        paint_back_button(painter, back_rect, back_response.hovered(), s);
        let go_back = keys.back || back_response.clicked();
        let title_x = back_rect.max.x - screen_rect.min.x + 30.0 * s;
        painter.text(
            screen_rect.min + Vec2::new(title_x, 56.0 * s),
            Align2::LEFT_TOP,
            fit_text(
                painter,
                &crumbs.join("  ›  "),
                &FontId::proportional(42.0 * s),
                screen_rect.width() - title_x - margin - 160.0 * s, // room for "12 / 140"
            ),
            FontId::proportional(42.0 * s),
            theme::text(),
        );
        if b.selected < n {
            painter.text(
                Pos2::new(screen_rect.max.x - margin, screen_rect.min.y + 72.0 * s),
                Align2::RIGHT_TOP,
                format!("{} / {n}", b.selected + 1),
                FontId::proportional(26.0 * s),
                theme::text_dim(),
            );
        }

        // Files have start options (long press: favorites, a video's tracks, a slideshow):
        // they open on release.
        let has_options = |b: &Browse, i: usize| {
            let entry = b
                .entries
                .get(i)
                .or_else(|| b.recent.get(i.checked_sub(n)?).map(|r| &r.entry));
            entry.is_some_and(|e| e.kind != EntryKind::Folder)
        };
        let mut activate = keys.enter && !has_options(&b, b.selected);
        let mut long = false;
        if keys.enter && has_options(&b, b.selected) {
            self.start_hold(HoldTarget::Entry(b.selected));
        }
        let mut selected_rect = None;
        if let Some(error) = &b.error {
            paint_overlay(
                painter,
                screen_rect,
                s,
                tr!("This folder can't be opened right now"),
                &elide(error, 90),
            );
        } else if total == 0 {
            painter.text(
                screen_rect.center(),
                Align2::CENTER_CENTER,
                tr!("Nothing to show here"),
                FontId::proportional(32.0 * s),
                theme::text_dim(),
            );
        }

        // Rows: the entries, then a "Recently played" heading and those files.
        enum Row {
            Entry(usize),
            Heading,
            Recent(usize),
        }
        let mut rows: Vec<Row> = (0..n).map(Row::Entry).collect();
        if !b.recent.is_empty() {
            rows.push(Row::Heading);
            rows.extend((0..b.recent.len()).map(Row::Recent));
        }
        let selected_row = if b.selected < n {
            b.selected
        } else {
            b.selected + 1 // after the heading
        };
        let first = selected_row
            .saturating_sub(visible / 2)
            .min(rows.len().saturating_sub(visible));
        for (r, row) in rows.iter().enumerate().skip(first).take(visible) {
            let y = top + (r - first) as f32 * row_h;
            let (i, entry, label, starred) = match row {
                Row::Heading => {
                    painter.text(
                        Pos2::new(
                            screen_rect.min.x + margin + 10.0 * s,
                            screen_rect.min.y + y + (row_h - 10.0 * s) / 2.0 + 8.0 * s,
                        ),
                        Align2::LEFT_CENTER,
                        tr!("Recently played"),
                        FontId::proportional(28.0 * s),
                        theme::text_dim(),
                    );
                    continue;
                }
                Row::Entry(i) => {
                    let entry = &b.entries[*i];
                    let starred = b.is_starred(&b.sub, &entry.name);
                    (*i, entry, entry.name.clone(), starred)
                }
                Row::Recent(j) => {
                    let item = &b.recent[*j];
                    let mut parts: Vec<&str> = item.sub.iter().map(String::as_str).collect();
                    parts.push(&item.entry.name);
                    let starred = b.is_starred(&item.sub, &item.entry.name);
                    (n + j, &item.entry, parts.join("  ›  "), starred)
                }
            };
            let rect = Rect::from_min_size(
                Pos2::new(screen_rect.min.x + margin, screen_rect.min.y + y),
                Vec2::new(screen_rect.width() - 2.0 * margin, row_h - 10.0 * s),
            );
            let selected = i == b.selected;
            theme::fill_box(
                painter,
                rect,
                CornerRadius::same((12.0 * s) as u8),
                if selected {
                    theme::accent()
                } else {
                    theme::tile()
                },
            );
            let icon_center = Pos2::new(rect.min.x + 45.0 * s, rect.center().y);
            paint_entry_icon(painter, entry.kind, icon_center, 20.0 * s);
            painter.text(
                Pos2::new(rect.min.x + 90.0 * s, rect.center().y),
                Align2::LEFT_CENTER,
                fit_text(
                    painter,
                    &label,
                    &FontId::proportional(30.0 * s),
                    rect.width() - 160.0 * s, // icon on the left, "›" on the right
                ),
                FontId::proportional(30.0 * s),
                theme::on(selected),
            );
            if starred {
                paint_star(
                    painter,
                    Pos2::new(rect.max.x - 45.0 * s, rect.center().y),
                    16.0 * s,
                    theme::on(selected),
                );
            }
            if entry.kind == EntryKind::Folder {
                painter.text(
                    Pos2::new(rect.max.x - 30.0 * s, rect.center().y),
                    Align2::RIGHT_CENTER,
                    "›",
                    FontId::proportional(36.0 * s),
                    if selected {
                        theme::on(true)
                    } else {
                        theme::text_dim()
                    },
                );
            }
            if selected {
                selected_rect = Some(rect);
            }
            let id = ui.make_persistent_id(("entry", i));
            let response = ui.interact(rect, id, Sense::click());
            if entry.kind != EntryKind::Folder {
                if !self.just_opened()
                    && response.contains_pointer()
                    && ui.ctx().input(|i| i.pointer.primary_pressed())
                {
                    b.selected = i;
                    self.start_hold(HoldTarget::Entry(i));
                }
            } else if response.clicked() {
                b.selected = i;
                activate = true;
            }
        }
        match self.follow_hold(Some(HoldTarget::Entry(b.selected))) {
            Some(Outcome::Short(_)) => activate = true,
            Some(Outcome::Long(_)) => {
                activate = true;
                long = true;
            }
            Some(Outcome::Holding(progress)) => {
                if let Some(rect) = selected_rect {
                    paint_hold_progress(painter, rect, s, progress);
                }
            }
            _ => {}
        }

        painter.text(
            Pos2::new(screen_rect.min.x + margin, screen_rect.max.y - 50.0 * s),
            Align2::LEFT_CENTER,
            tr!("Enter: open     Hold Enter on a file: options, ★ favorite     Esc / Backspace: back"),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );

        if go_back {
            self.hold = None; // a press in this folder must not open something in the next
            if let Some(origin) = b.origin.take() {
                self.screen = origin.screen();
                return;
            }
            match b.sub.pop() {
                None => return, // leave the folder: home screen
                Some(last) => b = Browse::open(folder, b.sub, Some(&last)),
            }
        } else if activate
            && let Some(item) = b.selected.checked_sub(n).and_then(|j| b.recent.get(j))
        {
            // Open it from its own folder, so "back" and next/previous track work there.
            let item = item.clone();
            let mut target = Browse::open(folder, item.sub, Some(&item.entry.name));
            target.origin = b.origin.take();
            let entry = target
                .entries
                .iter()
                .find(|e| e.path == item.entry.path)
                .cloned()
                .unwrap_or(item.entry);
            if long {
                self.entry_options(target, entry);
            } else {
                self.open_file(target, entry);
            }
            return;
        } else if activate && let Some(entry) = b.entries.get(b.selected).cloned() {
            if entry.kind == EntryKind::Folder {
                let mut sub = b.sub.clone();
                sub.push(entry.name);
                let origin = b.origin.take();
                b = Browse::open(folder, sub, None);
                b.origin = origin;
            } else if long {
                self.entry_options(b, entry);
                return;
            } else {
                self.open_file(b, entry);
                return;
            }
        }
        self.screen = Screen::Browse(b);
    }
}

impl App {
    fn picture_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        use crate::config::SlideTransition;
        let Screen::Picture(mut view) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        painter.rect_filled(screen_rect, 0.0, Color32::BLACK);
        let n = view.order.len();
        if n == 0 {
            self.screen = Screen::Browse(view.back);
            return;
        }
        let now = Instant::now();

        // Mouse: click on the left/right half = previous/next.
        let click = ui
            .interact(
                screen_rect,
                ui.make_persistent_id("picture"),
                Sense::click(),
            )
            .interact_pointer_pos()
            .filter(|_| ui.ctx().input(|i| i.pointer.any_click()));
        // On top of the click area above.
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        let prev = keys.left
            || keys.up
            || keys.media(MediaCommand::Previous)
            || click.is_some_and(|p| p.x < screen_rect.center().x);
        let next = keys.right
            || keys.down
            || keys.media(MediaCommand::Next)
            || keys.enter
            || click.is_some_and(|p| p.x >= screen_rect.center().x);
        if keys.back || back_response.clicked() {
            let path = view.files[view.wanted()].path.clone();
            self.screen = Screen::Browse(select(view.back, &path));
            return;
        }

        // Play/Pause: start the slideshow, pause / go on (with a timer) or end it (by hand).
        let play_pause = keys.media(MediaCommand::PlayPause);
        let play = keys.media(MediaCommand::Play);
        let pause = keys.media(MediaCommand::Pause);
        let stop = keys.media(MediaCommand::Stop);
        if play_pause || play || pause || stop || prev || next {
            view.caption_until = now + Duration::from_secs(3);
        }
        let timed = view
            .slideshow
            .as_ref()
            .map(|(settings, paused)| (settings.interval_secs > 0, *paused));
        match timed {
            None if play_pause || play => view.set_slideshow(Some(self.config().0.slideshow)),
            Some(_) if stop => view.set_slideshow(None),
            Some((true, paused)) if play_pause || (play && paused) || (pause && !paused) => {
                if let Some((_, p)) = &mut view.slideshow {
                    *p = !paused;
                }
                // Going on: the current picture counts from now.
                if let Some(c) = view.current.as_mut().filter(|_| paused) {
                    c.since = now;
                }
            }
            Some((false, _)) if play_pause => view.set_slideshow(None),
            _ => {}
        }
        if prev {
            view.step(false);
        }
        if next {
            view.step(true);
        }

        // The timer: the next picture when this one was shown long enough (also past one
        // that can't be shown). Without "endless" it stops at the last one.
        let wanted = view.wanted();
        if let Some((settings, false)) = view.slideshow.clone()
            && settings.interval_secs > 0
        {
            let shown_for = match (&view.current, &view.error) {
                (_, Some((i, _, since))) if *i == wanted => Some(now - *since),
                (Some(c), _) if c.index == wanted => Some(now - c.since),
                _ => None,
            };
            if let Some(shown_for) = shown_for {
                if crate::slideshow::due(shown_for, settings.interval_secs, settings.transition) {
                    if !view.step(true) {
                        view.slideshow = Some((settings, true)); // the end: paused there
                    }
                } else {
                    let total = Duration::from_secs(u64::from(settings.interval_secs))
                        + crate::slideshow::transition_time(settings.transition);
                    ui.ctx()
                        .request_repaint_after(total.saturating_sub(shown_for));
                }
            }
        }

        // Load the wanted picture in the background (or take the one loaded ahead), and in
        // a slideshow the next one ahead. Bigger for the Ken Burns zoom.
        let ken_burns = view
            .slideshow
            .as_ref()
            .is_some_and(|(settings, _)| settings.ken_burns);
        let ppp = ui.ctx().pixels_per_point();
        let enlarge = if ken_burns {
            crate::slideshow::KEN_BURNS_ZOOM
        } else {
            1.0
        };
        let (w, h) = (
            (screen_rect.width() * ppp * enlarge) as u32,
            (screen_rect.height() * ppp * enlarge) as u32,
        );
        let request = |view: &mut PictureView, index: usize| {
            if view.loading.contains(&index) {
                return;
            }
            view.loading.push(index);
            let (tx, ctx, path) = (
                self.picture_tx.clone(),
                ui.ctx().clone(),
                view.files[index].path.clone(),
            );
            std::thread::spawn(move || {
                let result = pictures::load(&path, w, h);
                let _ = tx.send((path, result));
                ctx.request_repaint();
            });
        };
        let wanted = view.wanted();
        let on_screen = view.current.as_ref().is_some_and(|c| c.index == wanted);
        let failed = view.error.as_ref().is_some_and(|e| e.0 == wanted);
        if !on_screen && !failed {
            match view.ahead.take() {
                Some((index, texture)) if index == wanted => view.show(index, texture),
                ahead => {
                    view.ahead = ahead;
                    request(&mut view, wanted);
                }
            }
        }
        if view.current.as_ref().is_some_and(|c| c.index == wanted)
            && let Some(next) = view.next_up()
            && view.ahead.as_ref().is_none_or(|(i, _)| *i != next)
        {
            request(&mut view, next);
        }

        // Draw: the transition from the previous picture, the Ken Burns movement.
        let transition = view.transition();
        let interval = view
            .slideshow
            .as_ref()
            .map_or(0, |(settings, _)| settings.interval_secs);
        let ken_time = crate::slideshow::ken_burns_time(interval, transition).as_secs_f32();
        let mut animating = false;
        // Returns whether it is still moving.
        let draw = |shown: &ShownPicture, tint: Color32, offset: Vec2| -> bool {
            let size = shown.texture.size_vec2();
            let scale = (screen_rect.width() / size.x).min(screen_rect.height() / size.y);
            let mut rect = Rect::from_center_size(screen_rect.center(), size * scale);
            let mut moving = false;
            if ken_burns {
                let t = (now - shown.since).as_secs_f32() / ken_time;
                moving = t < 1.0;
                let (zoom, [dx, dy]) = crate::slideshow::ken_burns(shown.index, t);
                let half = rect.size() / 2.0;
                rect = Rect::from_center_size(
                    rect.center() + Vec2::new(dx * half.x, dy * half.y),
                    rect.size() * zoom,
                );
            }
            painter.image(
                shown.texture.id(),
                rect.translate(offset),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                tint,
            );
            moving
        };
        let progress = view.current.as_ref().map_or(1.0, |c| {
            crate::slideshow::progress(now - c.since, transition)
        });
        if progress >= 1.0 {
            view.previous = None;
        }
        let loading_next = !view.current.as_ref().is_some_and(|c| c.index == wanted)
            && !view.error.as_ref().is_some_and(|e| e.0 == wanted);
        let height = screen_rect.height();
        let dir = if view.forward { 1.0 } else { -1.0 };
        if let Some(previous) = &view.previous {
            animating = true;
            match transition {
                SlideTransition::Fade => {
                    draw(
                        previous,
                        Color32::WHITE.gamma_multiply(1.0 - progress),
                        Vec2::ZERO,
                    );
                }
                SlideTransition::Slide => {
                    draw(
                        previous,
                        Color32::WHITE,
                        Vec2::new(0.0, -progress * height * dir),
                    );
                }
                SlideTransition::None => {}
            }
        }
        let failed = view.error.as_ref().is_some_and(|e| e.0 == wanted);
        if let Some(current) = view.current.as_ref().filter(|_| !failed) {
            let (tint, offset) = if loading_next {
                (Color32::from_gray(90), Vec2::ZERO) // the next picture is still loading
            } else if view.previous.is_some() {
                match transition {
                    SlideTransition::Fade => (Color32::WHITE.gamma_multiply(progress), Vec2::ZERO),
                    SlideTransition::Slide => (
                        Color32::WHITE,
                        Vec2::new(0.0, (1.0 - progress) * height * dir),
                    ),
                    SlideTransition::None => (Color32::WHITE, Vec2::ZERO),
                }
            } else {
                (Color32::WHITE, Vec2::ZERO)
            };
            animating |= draw(current, tint, offset);
        }
        if animating {
            ui.ctx().request_repaint();
        }
        if let Some((_, error, _)) = view.error.as_ref().filter(|e| e.0 == wanted) {
            paint_overlay(
                painter,
                screen_rect,
                s,
                tr!("This picture can't be shown"),
                &elide(error, 90),
            );
        } else if loading_next && view.current.is_none() {
            painter.text(
                screen_rect.center(),
                Align2::CENTER_CENTER,
                tr!("Loading…"),
                FontId::proportional(32.0 * s),
                theme::text_dim(),
            );
        }

        // Caption: always in the plain viewer; in a slideshow for a moment after a key and
        // while it is paused.
        let paused = view.slideshow.as_ref().map(|(_, paused)| *paused);
        let caption = paused.is_none_or(|p| p) || now < view.caption_until;
        if caption {
            if paused == Some(false) {
                ui.ctx().request_repaint_after(view.caption_until - now);
            }
            let band = Rect::from_min_max(
                Pos2::new(screen_rect.min.x, screen_rect.max.y - 70.0 * s),
                screen_rect.max,
            );
            painter.rect_filled(band, 0.0, Color32::from_black_alpha(150));
            painter.text(
                Pos2::new(band.min.x + 40.0 * s, band.center().y),
                Align2::LEFT_CENTER,
                fit_text(
                    painter,
                    &view.files[wanted].name,
                    &FontId::proportional(24.0 * s),
                    band.width() * 0.45,
                ),
                FontId::proportional(24.0 * s),
                theme::text(),
            );
            let (pos, total) = (view.pos + 1, n);
            let hint = match &view.slideshow {
                None => tr!(
                    "{n} / {total}     ← →  ·  Play/Pause: slideshow  ·  Esc: back",
                    n = pos,
                    total = total
                ),
                Some((settings, _)) if settings.interval_secs == 0 => tr!(
                    "{n} / {total}     Slideshow  ·  ← →  ·  Esc: back",
                    n = pos,
                    total = total
                ),
                Some((_, true)) => tr!(
                    "{n} / {total}     Slideshow paused  ·  Play/Pause: go on  ·  Esc: back",
                    n = pos,
                    total = total
                ),
                Some((_, false)) => tr!(
                    "{n} / {total}     Slideshow  ·  Play/Pause: pause  ·  Esc: back",
                    n = pos,
                    total = total
                ),
            };
            painter.text(
                Pos2::new(band.max.x - 40.0 * s, band.center().y),
                Align2::RIGHT_CENTER,
                hint,
                FontId::proportional(22.0 * s),
                theme::text_dim(),
            );
            paint_back_button(painter, back_rect, back_response.hovered(), s);
        }
        self.screen = Screen::Picture(view);
    }

    fn music_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let (config, _) = self.config();
        let Screen::Music(mut view) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let state = view.player.state();
        let current = view.start + state.playlist_pos.unwrap_or(0);
        let current_path = view.tracks.get(current).map(|t| t.path.clone());
        view.update_cover(ui.ctx(), current_path.as_deref());
        if let Some(track) = view.tracks.get(current)
            && view.recorded.as_ref() != Some(&track.path)
        {
            if remembers_files(&config, &view.back.folder_id) {
                recent::record(
                    &view.back.folder_id,
                    &view.back.sub,
                    &track.name,
                    recent::Kind::Audio,
                );
            }
            crate::favorites::opened(&view.back.folder_id, &view.back.sub, &track.name);
            view.recorded = Some(track.path.clone());
        }
        let back_to_browser = |view: MusicView| -> Screen {
            let browse = view.back.clone();
            Screen::Browse(match &current_path {
                Some(p) => select(browse, p),
                None => browse,
            })
        };
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        paint_back_button(painter, back_rect, back_response.hovered(), s);
        if keys.back || keys.media(MediaCommand::Stop) || back_response.clicked() {
            view.player.stop();
            self.screen = back_to_browser(view);
            return;
        }
        if view.player.finished() {
            self.screen = back_to_browser(view);
            return;
        }
        let paused = state.paused;
        if keys.enter
            || keys.media(MediaCommand::PlayPause)
            || (keys.media(MediaCommand::Play) && paused)
            || (keys.media(MediaCommand::Pause) && !paused)
        {
            view.player.toggle_pause();
        }
        if keys.left || keys.media(MediaCommand::Previous) {
            view.player.previous();
        }
        if keys.right || keys.media(MediaCommand::Next) {
            view.player.next();
        }
        if keys.up {
            view.player.seek(30.0);
        }
        if keys.down {
            view.player.seek(-30.0);
        }

        let center = screen_rect.center();
        match &view.cover {
            Some((_, texture)) => {
                // Fit into a 300 × 300 square above the title, keeping the aspect ratio.
                let size = texture.size_vec2();
                let scale = (300.0 * s / size.x).min(300.0 * s / size.y);
                let rect = Rect::from_center_size(center - Vec2::new(0.0, 210.0 * s), size * scale);
                painter.image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => paint_entry_icon(
                painter,
                EntryKind::Audio,
                center - Vec2::new(0.0, 200.0 * s),
                90.0 * s,
            ),
        }
        let title = view
            .tracks
            .get(current)
            .map(|t| {
                std::path::Path::new(&t.name)
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| t.name.clone())
            })
            .unwrap_or_default();
        painter.text(
            center + Vec2::new(0.0, -20.0 * s),
            Align2::CENTER_CENTER,
            fit_text(
                painter,
                &title,
                &FontId::proportional(44.0 * s),
                screen_rect.width() - 160.0 * s,
            ),
            FontId::proportional(44.0 * s),
            theme::text(),
        );
        let folder_name = self
            .config()
            .0
            .folders
            .iter()
            .find(|f| f.id == view.back.folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        painter.text(
            center + Vec2::new(0.0, 35.0 * s),
            Align2::CENTER_CENTER,
            tr!(
                "{folder}  ·  Track {n} of {total}",
                folder = folder_name,
                n = current + 1,
                total = view.tracks.len()
            ),
            FontId::proportional(24.0 * s),
            theme::text_dim(),
        );

        // Progress
        let bar = Rect::from_center_size(
            center + Vec2::new(0.0, 110.0 * s),
            Vec2::new(900.0 * s, 10.0 * s),
        );
        let radius = CornerRadius::same((5.0 * s) as u8);
        painter.rect_filled(bar, radius, Color32::from_rgb(0x3a, 0x40, 0x55));
        if let (Some(pos), Some(dur)) = (state.position, state.duration)
            && dur > 0.0
        {
            let mut done = bar;
            done.set_width(bar.width() * (pos / dur).clamp(0.0, 1.0) as f32);
            painter.rect_filled(done, radius, theme::accent());
        }
        let time = |t: Option<f64>| t.map(resume::format_time).unwrap_or_else(|| "–".into());
        painter.text(
            Pos2::new(bar.min.x, bar.max.y + 14.0 * s),
            Align2::LEFT_TOP,
            time(state.position),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );
        painter.text(
            Pos2::new(bar.max.x, bar.max.y + 14.0 * s),
            Align2::RIGHT_TOP,
            time(state.duration),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );
        if state.paused {
            painter.text(
                center + Vec2::new(0.0, 200.0 * s),
                Align2::CENTER_CENTER,
                tr!("Paused"),
                FontId::proportional(32.0 * s),
                theme::text(),
            );
        }
        painter.text(
            Pos2::new(center.x, screen_rect.max.y - 60.0 * s),
            Align2::CENTER_CENTER,
            tr!("Enter: pause   ← →: previous / next   ↑ ↓: ±30 s   Esc: stop"),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        self.screen = Screen::Music(view);
    }

    fn radio_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Screen::Radio(mut view) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        paint_back_button(painter, back_rect, back_response.hovered(), s);
        if keys.back || keys.media(MediaCommand::Stop) || back_response.clicked() {
            view.player.stop();
            return; // home screen
        }
        let step = if keys.left || keys.media(MediaCommand::Previous) {
            -1
        } else if keys.right || keys.media(MediaCommand::Next) {
            1
        } else {
            0
        };
        if step != 0 && view.stations.len() > 1 {
            let count = view.stations.len() as isize;
            view.index = (view.index as isize + step).rem_euclid(count) as usize;
            view.player.stop();
            let ctx = ui.ctx().clone();
            match AudioPlayer::start_stream(&view.station().url, move || ctx.request_repaint()) {
                Ok(player) => view.player = player,
                Err(e) => {
                    self.screen = message(e);
                    return;
                }
            }
        }

        let station = view.station();
        let center = screen_rect.center();
        let edge = 320.0 * s;
        let logo_rect =
            Rect::from_center_size(center - Vec2::new(0.0, 200.0 * s), Vec2::splat(edge));
        let logo = self.channel_logo(ui.ctx(), ChannelKind::Radio, &station.id);
        paint_logo_plate(
            painter,
            logo_rect,
            station,
            logo.as_ref(),
            0.0,
            CornerRadius::same((24.0 * s) as u8),
            1.0,
        );
        let logo_response = ui.interact(
            logo_rect,
            ui.make_persistent_id("radio-logo"),
            Sense::click(),
        );

        let state = view.player.state();
        let failed = view.player.finished();
        let paused = state.paused;
        if !failed
            && (keys.enter
                || logo_response.clicked()
                || keys.media(MediaCommand::PlayPause)
                || (keys.media(MediaCommand::Play) && paused)
                || (keys.media(MediaCommand::Pause) && !paused))
        {
            view.player.toggle_pause();
        }
        painter.text(
            center + Vec2::new(0.0, 20.0 * s),
            Align2::CENTER_CENTER,
            fit_text(
                painter,
                &station.name,
                &FontId::proportional(48.0 * s),
                screen_rect.width() - 160.0 * s,
            ),
            FontId::proportional(48.0 * s),
            theme::text(),
        );
        let line = if failed {
            tr!("This station can't be played right now.").to_string()
        } else if paused {
            tr!("Paused").to_string()
        } else {
            state
                .now_playing
                .clone()
                .unwrap_or_else(|| tr!("Live").to_string())
        };
        painter.text(
            center + Vec2::new(0.0, 85.0 * s),
            Align2::CENTER_CENTER,
            fit_text(
                painter,
                &line,
                &FontId::proportional(28.0 * s),
                screen_rect.width() - 160.0 * s,
            ),
            FontId::proportional(28.0 * s),
            theme::text_dim(),
        );
        if view.stations.len() > 1 {
            painter.text(
                center + Vec2::new(0.0, 150.0 * s),
                Align2::CENTER_CENTER,
                tr!(
                    "Station {n} of {total}",
                    n = view.index + 1,
                    total = view.stations.len()
                ),
                FontId::proportional(22.0 * s),
                theme::text_dim(),
            );
        }
        let hint = if view.stations.len() > 1 {
            tr!("Enter: pause   ← →: other station   Esc: stop")
        } else {
            tr!("Enter: pause   Esc: stop")
        };
        painter.text(
            Pos2::new(center.x, screen_rect.max.y - 60.0 * s),
            Align2::CENTER_CENTER,
            hint,
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        self.screen = Screen::Radio(view);
    }

    fn video_choose_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        use crate::tracks::{self, Pick, TrackKind};
        let Screen::VideoChoose(mut menu) = std::mem::replace(&mut self.screen, Screen::Home)
        else {
            return;
        };
        if let Some(t) = &mut menu.tracks
            && let Some(rx) = &t.probe
        {
            match rx.try_recv() {
                Ok(result) => {
                    let found = result.unwrap_or_default();
                    t.list = found.tracks;
                    t.duration = found.duration;
                    t.probe = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => t.probe = None,
            }
        }

        // The list of subtitles or audio tracks.
        if let Some(t) = &mut menu.tracks
            && let Some((kind, mut selected)) = t.picking
        {
            let options = t.options(kind);
            let current = t.current_pick(kind);
            if keys.prev() {
                selected = selected.saturating_sub(1);
            }
            if keys.next() {
                selected = (selected + 1).min(options.len().saturating_sub(1));
            }
            let items: Vec<MenuItem> = options
                .iter()
                .map(|pick| {
                    let mark = if *pick == current { "  ✓" } else { "" };
                    let track = match pick {
                        Pick::Track(id) => t.list.iter().find(|x| x.kind == kind && x.id == *id),
                        Pick::Off => None,
                    };
                    match track {
                        Some(track) => MenuItem::new(
                            format!("{}{mark}", tracks::label(track)),
                            tracks::hint(track),
                        ),
                        None => MenuItem::new(format!("{}{mark}", tr!("No subtitles")), ""),
                    }
                })
                .collect();
            let title = match kind {
                TrackKind::Subtitle => tr!("Subtitles"),
                TrackKind::Audio => tr!("Audio"),
            };
            let clicked = paint_menu(ui, painter, screen_rect, s, title, &items, selected)
                .filter(|_| !self.just_opened());
            t.picking = Some((kind, selected));
            if keys.back {
                t.picking = None;
            } else if let Some(i) = clicked.or(keys.enter.then_some(selected))
                && let Some(pick) = options.get(i)
            {
                match kind {
                    TrackKind::Subtitle => t.subtitle = Some(*pick),
                    TrackKind::Audio => t.audio = Some(*pick),
                }
                t.picking = None;
            }
            self.screen = Screen::VideoChoose(menu);
            return;
        }

        let items = video_items(menu.position, menu.tracks.as_ref());
        let last = items.len() - 1;
        let mut selected = menu.selected.min(last);
        // "Reading …" can't be chosen: step over it.
        if keys.prev() {
            selected = selected.saturating_sub(1);
            if items[selected] == VideoItem::Reading {
                selected = selected.saturating_sub(1);
            }
        }
        if keys.next() {
            selected = (selected + 1).min(last);
            if items[selected] == VideoItem::Reading {
                selected = (selected + 1).min(last);
            }
        }
        menu.selected = selected;
        let track_row = |kind: TrackKind, label: &str| {
            let t = menu.tracks.as_ref();
            let track = t.and_then(|t| t.current(kind));
            let name = track.map_or_else(|| tr!("Off").to_string(), tracks::label);
            MenuItem::new(
                format!("{label}: {name}"),
                track.map(tracks::hint).unwrap_or_default(),
            )
        };
        let starred = menu.back.is_starred(&menu.back.sub, &menu.entry.name);
        let menu_items: Vec<MenuItem> = items
            .iter()
            .map(|item| match item {
                VideoItem::Resume(position) => MenuItem::new(
                    tr!("Resume from {time}", time = resume::format_time(*position)),
                    tr!("Continues where you stopped"),
                ),
                VideoItem::Beginning => MenuItem::new(
                    tr!("Play from beginning"),
                    tr!("Starts the video from the start"),
                ),
                VideoItem::Play => MenuItem::new(tr!("Play"), ""),
                VideoItem::Subtitles => track_row(TrackKind::Subtitle, tr!("Subtitles")),
                VideoItem::Audio => track_row(TrackKind::Audio, tr!("Audio")),
                VideoItem::WatchToEnd => {
                    let duration = menu.tracks.as_ref().and_then(|t| t.duration);
                    let allowed = crate::usage::watch_to_end_secs(
                        duration.unwrap_or_default(),
                        menu.position,
                    );
                    MenuItem::new(
                        match menu.position {
                            Some(p) => tr!(
                                "Watch from {time} to the end, then lock",
                                time = resume::format_time(p)
                            ),
                            None => tr!("Watch to the end, then lock").into(),
                        },
                        tr!(
                            "Allows {time} (the rest + 5 min), then locks.",
                            time = resume::format_time(allowed as f64)
                        ),
                    )
                }
                VideoItem::Reading => MenuItem {
                    enabled: false,
                    ..MenuItem::new(tr!("Reading subtitles and audio tracks…"), "")
                },
                VideoItem::Favorite => favorite_item(starred),
                VideoItem::Back => MenuItem::new(tr!("Back"), ""),
            })
            .collect();
        let title = menu.entry.name.clone();
        let clicked = paint_menu(ui, painter, screen_rect, s, &title, &menu_items, selected)
            .filter(|_| !self.just_opened());
        let chosen = clicked.or(keys.enter.then_some(selected)).map(|i| items[i]);
        let picks = menu
            .tracks
            .as_ref()
            .map_or((None, None), |t| (t.audio, t.subtitle));
        let VideoMenu { back, entry, .. } = match chosen {
            _ if keys.back => {
                self.screen = Screen::Browse(menu.back);
                return;
            }
            Some(kind @ (VideoItem::Subtitles | VideoItem::Audio)) => {
                let kind = if kind == VideoItem::Audio {
                    TrackKind::Audio
                } else {
                    TrackKind::Subtitle
                };
                if let Some(t) = &mut menu.tracks {
                    let current = t.current_pick(kind);
                    let at = t.options(kind).iter().position(|p| *p == current);
                    t.picking = Some((kind, at.unwrap_or(0)));
                }
                self.screen = Screen::VideoChoose(menu);
                return;
            }
            Some(VideoItem::Back) => {
                self.screen = Screen::Browse(menu.back);
                return;
            }
            Some(VideoItem::Favorite) => {
                let sub = menu.back.sub.clone();
                menu.back.toggle_star(&sub, &menu.entry);
                self.favorites_tile = None;
                self.screen = Screen::VideoChoose(menu);
                return;
            }
            Some(VideoItem::WatchToEnd) => {
                self.screen = Screen::VideoChoose(menu);
                self.watch_to_end();
                return;
            }
            Some(VideoItem::Resume(_) | VideoItem::Beginning | VideoItem::Play) => *menu,
            Some(VideoItem::Reading) | None => {
                self.screen = Screen::VideoChoose(menu);
                return;
            }
        };
        let start = match chosen {
            Some(VideoItem::Resume(position)) => Some(position),
            _ => None,
        };
        self.start_video(back, entry, start, picks.0, picks.1);
    }
}

impl App {
    fn search_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Screen::Search(mut view) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        let ctx = ui.ctx().clone();
        let (config, _) = self.config();
        if !config.home.search {
            return; // switched off in the meantime: home screen
        }
        let rows = keyboard_rows();
        let margin = 80.0 * s;

        // Typing on a keyboard (Space types a space instead of pressing the focused key;
        // Backspace deletes while there is something to delete).
        let (typed, space, backspace) = ctx.input(|i| {
            let typed: String = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            (
                typed,
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Backspace),
            )
        });
        view.type_text(&typed);
        let mut enter = keys.enter && !space;
        let deleting = backspace && !view.query.is_empty();
        if deleting {
            view.query.pop();
        }

        // Results for the current query (again when an index changed).
        let (indexes, generation, building) = {
            let state = self
                .indexer
                .shared
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let ids: Vec<&String> = config.folders.iter().map(|f| &f.id).collect();
            (
                state.indexes.clone(),
                state.generation,
                ids.iter().any(|id| state.pending.contains(*id)),
            )
        };
        if view.searched.as_ref() != Some(&(view.query.clone(), generation)) {
            let folders: Vec<(String, String)> = config
                .folders
                .iter()
                .filter(|f| self.folder_ok.get(&f.id).copied().unwrap_or(false))
                .map(|f| (f.id.clone(), f.name.clone()))
                .collect();
            view.hits = crate::search::search(&indexes, &folders, &view.query);
            view.searched = Some((view.query.clone(), generation));
            view.first = 0;
            if let SearchFocus::Hit(i) = view.focus {
                view.focus = match view.hits.len() {
                    0 => SearchFocus::Key(0, KEYBOARD_COLUMNS - 1),
                    n => SearchFocus::Hit(i.min(n - 1)),
                };
            }
        }
        if building {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        // Layout: keyboard on the left, results on the right.
        let key = 78.0 * s;
        let gap = 10.0 * s;
        let pad_top = 250.0 * s;
        let pad_width = KEYBOARD_COLUMNS as f32 * key + (KEYBOARD_COLUMNS - 1) as f32 * gap;
        let list_left = margin + pad_width + 60.0 * s;
        let row_h = 74.0 * s;
        let list_top = 150.0 * s;
        let visible =
            (((screen_rect.height() - list_top - 90.0 * s) / row_h).floor() as usize).max(1);

        // Navigation
        match view.focus {
            SearchFocus::Key(r, c) => {
                let (mut r, mut c) = (r.min(rows.len() - 1), c);
                c = c.min(rows[r].len() - 1);
                if keys.up && r > 0 {
                    c = key_column_to(&rows, (r, c), r - 1);
                    r -= 1;
                } else if keys.down && r + 1 < rows.len() {
                    c = key_column_to(&rows, (r, c), r + 1);
                    r += 1;
                } else if keys.left && c > 0 {
                    c -= 1;
                } else if keys.right && c + 1 < rows[r].len() {
                    c += 1;
                } else if keys.right && !view.hits.is_empty() {
                    view.focus = SearchFocus::Hit(view.first);
                }
                if matches!(view.focus, SearchFocus::Key(..)) {
                    view.focus = SearchFocus::Key(r, c);
                }
            }
            SearchFocus::Hit(i) => {
                let n = view.hits.len();
                let mut i = i;
                if keys.up {
                    i = i.saturating_sub(1);
                }
                if keys.down {
                    i = (i + 1).min(n.saturating_sub(1));
                }
                if keys.page_up {
                    i = i.saturating_sub(visible);
                }
                if keys.page_down {
                    i = (i + visible).min(n.saturating_sub(1));
                }
                view.focus = if keys.left || n == 0 {
                    SearchFocus::Key(0, KEYBOARD_COLUMNS - 1)
                } else {
                    SearchFocus::Hit(i)
                };
            }
        }
        let wheel: f32 = ctx.input(|i| {
            i.events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } => delta.y,
                    _ => 0.0,
                })
                .sum()
        });
        if wheel > 0.0 {
            view.first = view.first.saturating_sub(1);
        } else if wheel < 0.0 && view.first + visible < view.hits.len() {
            view.first += 1;
        }
        if let SearchFocus::Hit(i) = view.focus {
            if i < view.first {
                view.first = i;
            } else if i >= view.first + visible {
                view.first = i + 1 - visible;
            }
        }

        // Header and what is typed
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        paint_back_button(painter, back_rect, back_response.hovered(), s);
        let title_x = back_rect.max.x - screen_rect.min.x + 30.0 * s;
        painter.text(
            screen_rect.min + Vec2::new(title_x, 56.0 * s),
            Align2::LEFT_TOP,
            tr!("Search"),
            FontId::proportional(42.0 * s),
            theme::text(),
        );
        let field = Rect::from_min_size(
            screen_rect.min + Vec2::new(margin, list_top),
            Vec2::new(pad_width, 72.0 * s),
        );
        theme::fill_box(
            painter,
            field,
            CornerRadius::same((14.0 * s) as u8),
            theme::tile(),
        );
        let font = FontId::proportional(32.0 * s);
        let blink = (ctx.input(|i| i.time) * 2.0) as i64 % 2 == 0;
        ctx.request_repaint_after(Duration::from_millis(500));
        let (shown, color) = if view.query.is_empty() {
            (tr!("Type to search").to_string(), theme::text_dim())
        } else {
            let cursor = if blink { "|" } else { " " };
            (format!("{}{cursor}", view.query), theme::text())
        };
        painter.text(
            Pos2::new(field.min.x + 24.0 * s, field.center().y),
            Align2::LEFT_CENTER,
            fit_text(painter, &shown, &font, field.width() - 48.0 * s),
            font,
            color,
        );

        // The on-screen keyboard
        let mut pressed = None;
        for (r, row) in rows.iter().enumerate() {
            let mut col_x = 0usize;
            for (c, (cap, width)) in row.iter().enumerate() {
                let rect = Rect::from_min_size(
                    screen_rect.min
                        + Vec2::new(
                            margin + col_x as f32 * (key + gap),
                            pad_top + r as f32 * (key + gap),
                        ),
                    Vec2::new(*width as f32 * key + (*width - 1) as f32 * gap, key),
                );
                col_x += width;
                let focused = view.focus == SearchFocus::Key(r, c);
                theme::fill_box(
                    painter,
                    rect,
                    CornerRadius::same((12.0 * s) as u8),
                    if focused {
                        theme::accent()
                    } else {
                        theme::tile()
                    },
                );
                let label = match cap {
                    KeyCap::Char(ch) => ch.to_string(),
                    KeyCap::Space => tr!("Space").into(),
                    KeyCap::Delete => "⌫".into(),
                    KeyCap::Clear => tr!("Clear").into(),
                };
                let size = if matches!(cap, KeyCap::Char(_)) {
                    34.0
                } else {
                    26.0
                };
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(size * s),
                    theme::on(focused),
                );
                let id = ui.make_persistent_id(("search-key", r, c));
                if ui.interact(rect, id, Sense::click()).clicked() && !self.just_opened() {
                    view.focus = SearchFocus::Key(r, c);
                    pressed = Some(*cap);
                }
            }
        }

        // Results
        let list_width = screen_rect.width() - list_left - margin;
        let mut open = None;
        if view.hits.is_empty() {
            let text = if view.query.trim().is_empty() {
                tr!("Find files and folders by name")
            } else if building && indexes.is_empty() {
                tr!("The search is being prepared…")
            } else {
                tr!("Nothing found")
            };
            painter.text(
                screen_rect.min + Vec2::new(list_left, list_top + 30.0 * s),
                Align2::LEFT_TOP,
                text,
                FontId::proportional(30.0 * s),
                theme::text_dim(),
            );
        }
        for (i, hit) in view.hits.iter().enumerate().skip(view.first).take(visible) {
            let rect = Rect::from_min_size(
                screen_rect.min + Vec2::new(list_left, list_top + (i - view.first) as f32 * row_h),
                Vec2::new(list_width, row_h - 10.0 * s),
            );
            let focused = view.focus == SearchFocus::Hit(i);
            theme::fill_box(
                painter,
                rect,
                CornerRadius::same((12.0 * s) as u8),
                if focused {
                    theme::accent()
                } else {
                    theme::tile()
                },
            );
            paint_entry_icon(
                painter,
                hit.kind.into(),
                Pos2::new(rect.min.x + 40.0 * s, rect.center().y),
                18.0 * s,
            );
            let folder = config
                .folders
                .iter()
                .find(|f| f.id == hit.folder_id)
                .map_or("", |f| f.name.as_str());
            let mut parts = vec![folder];
            parts.extend(hit.sub.iter().map(String::as_str));
            parts.push(&hit.name);
            let font = FontId::proportional(28.0 * s);
            painter.text(
                Pos2::new(rect.min.x + 80.0 * s, rect.center().y),
                Align2::LEFT_CENTER,
                fit_text(
                    painter,
                    &parts.join("  ›  "),
                    &font,
                    rect.width() - 110.0 * s,
                ),
                font,
                theme::on(focused),
            );
            let id = ui.make_persistent_id(("search-hit", i));
            if ui.interact(rect, id, Sense::click()).clicked() && !self.just_opened() {
                open = Some(i);
            }
        }
        if view.hits.len() > visible {
            painter.text(
                Pos2::new(screen_rect.max.x - margin, screen_rect.max.y - 50.0 * s),
                Align2::RIGHT_CENTER,
                format!(
                    "{}–{} / {}",
                    view.first + 1,
                    (view.first + visible).min(view.hits.len()),
                    view.hits.len()
                ),
                FontId::proportional(22.0 * s),
                theme::text_dim(),
            );
        }

        // Keys
        if self.just_opened() {
            enter = false;
        }
        if enter {
            match view.focus {
                SearchFocus::Key(r, c) => {
                    pressed = rows.get(r).and_then(|row| row.get(c)).map(|k| k.0)
                }
                SearchFocus::Hit(i) => open = Some(i),
            }
        }
        if let Some(cap) = pressed {
            view.press(cap);
        }
        let leave = (keys.back && !deleting) || back_response.clicked();
        if leave {
            return; // home screen
        }
        if let Some(i) = open
            && let Some(hit) = view.hits.get(i).cloned()
        {
            view.focus = SearchFocus::Hit(i);
            self.open_hit(view, hit);
            return;
        }
        self.screen = Screen::Search(view);
    }

    /// Open a found folder, or a found file from its folder (checked again by the folder
    /// browser's rules: something gone or no longer allowed just isn't there). Back
    /// returns to the search.
    fn open_hit(&mut self, view: Box<SearchView>, hit: crate::search::Hit) {
        let (config, _) = self.config();
        let Some(folder) = config.folders.iter().find(|f| f.id == hit.folder_id) else {
            self.screen = Screen::Search(view);
            return;
        };
        if hit.kind == crate::search::Kind::Folder {
            let mut sub = hit.sub;
            sub.push(hit.name);
            let mut b = Browse::open(folder, sub, None);
            b.origin = Some(Origin::Search(view));
            self.screen = Screen::Browse(b);
            return;
        }
        let mut b = Browse::open(folder, hit.sub, Some(&hit.name));
        b.origin = Some(Origin::Search(view));
        match b.entries.iter().find(|e| e.name == hit.name).cloned() {
            Some(entry) if entry.kind != EntryKind::Folder => self.open_file(b, entry),
            _ => self.screen = Screen::Browse(b),
        }
    }
}

impl App {
    /// Read the favorites for the view's filters: only this home screen's folders that are
    /// available, and only files the folder browser would show (`library::file_entry`).
    fn refresh_favorites(&self, view: &mut FavoritesView) {
        use crate::favorites::{Favorites, Filter as FavFilter};
        let (config, _) = self.config();
        let available: Vec<&FolderSettings> = config
            .folders
            .iter()
            .filter(|f| self.folder_ok.get(&f.id).copied().unwrap_or(false))
            .collect();
        let ids: Vec<&str> = available.iter().map(|f| f.id.as_str()).collect();
        let favorites = Favorites::load();
        let all = favorites.list(&ids, &FavFilter::default());
        view.folders = available
            .iter()
            .filter(|f| all.iter().any(|i| i.folder == f.id))
            .map(|f| (f.id.clone(), f.name.clone()))
            .collect();
        if view
            .folder
            .as_ref()
            .is_some_and(|id| !view.folders.iter().any(|(f, _)| f == id))
        {
            view.folder = None;
        }
        let filter = FavFilter {
            kind: view.kind,
            folder: view.folder.clone(),
        };
        let rows: Vec<FavoriteRow> = favorites
            .list(&ids, &filter)
            .into_iter()
            .filter_map(|item| {
                let folder = available.iter().find(|f| f.id == item.folder)?;
                let root = PathBuf::from(&folder.path);
                let entry =
                    library::file_entry(&root, &item.sub, &item.name, &Filter::from(*folder))?;
                (crate::favorites::Kind::of(entry.kind) == Some(item.kind)).then(|| FavoriteRow {
                    item,
                    entry,
                    folder_name: folder.name.clone(),
                })
            })
            .collect();
        if let FavoritesFocus::Item(i) = view.focus {
            view.focus = FavoritesFocus::Item(i.min(rows.len().saturating_sub(1)));
        }
        view.items = Some(rows);
    }

    fn favorites_screen(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        screen_rect: Rect,
        s: f32,
        keys: &Keys,
    ) {
        let Screen::Favorites(mut view) = std::mem::replace(&mut self.screen, Screen::Home) else {
            return;
        };
        if view.items.is_none() {
            self.refresh_favorites(&mut view);
        }
        let count = view.items.as_ref().map_or(0, Vec::len);
        let margin = 80.0 * s;
        let filter_top = 150.0 * s;
        let list_top = 260.0 * s;
        let row_h = 78.0 * s;
        let visible =
            (((screen_rect.height() - list_top - 80.0 * s) / row_h).floor() as usize).max(1);

        // Navigation: the two filters on top (left / right between them, OK changes the
        // value), the list below.
        let mut changed = false;
        let mut open = None;
        let mut enter = keys.enter && !self.just_opened();
        match view.focus {
            FavoritesFocus::Kind | FavoritesFocus::Folder => {
                if keys.left {
                    view.focus = FavoritesFocus::Kind;
                }
                if keys.right {
                    view.focus = FavoritesFocus::Folder;
                }
                if keys.down && count > 0 {
                    view.focus = FavoritesFocus::Item(view.first.min(count - 1));
                }
            }
            FavoritesFocus::Item(i) => {
                if keys.up && i == 0 {
                    view.focus = FavoritesFocus::Kind;
                } else if keys.up {
                    view.focus = FavoritesFocus::Item(i - 1);
                }
                if keys.down && i + 1 < count {
                    view.focus = FavoritesFocus::Item(i + 1);
                }
                if keys.page_up {
                    view.focus = FavoritesFocus::Item(i.saturating_sub(visible));
                }
                if keys.page_down && count > 0 {
                    view.focus = FavoritesFocus::Item((i + visible).min(count - 1));
                }
                if count == 0 {
                    view.focus = FavoritesFocus::Kind;
                }
            }
        }

        // Header
        let (back_rect, back_response) = back_button(ui, screen_rect, s);
        paint_back_button(painter, back_rect, back_response.hovered(), s);
        let title_x = back_rect.max.x - screen_rect.min.x + 30.0 * s;
        painter.text(
            screen_rect.min + Vec2::new(title_x, 56.0 * s),
            Align2::LEFT_TOP,
            tr!("Favorites"),
            FontId::proportional(42.0 * s),
            theme::text(),
        );
        if let FavoritesFocus::Item(i) = view.focus
            && count > 0
        {
            painter.text(
                Pos2::new(screen_rect.max.x - margin, screen_rect.min.y + 72.0 * s),
                Align2::RIGHT_TOP,
                format!("{} / {count}", i + 1),
                FontId::proportional(26.0 * s),
                theme::text_dim(),
            );
        }

        // Filters
        let kind_label = match view.kind {
            None => tr!("All kinds"),
            Some(crate::favorites::Kind::Video) => tr!("Videos"),
            Some(crate::favorites::Kind::Audio) => tr!("Music"),
            Some(crate::favorites::Kind::Image) => tr!("Pictures"),
        };
        let folder_label = view
            .folder
            .as_ref()
            .and_then(|id| view.folders.iter().find(|(f, _)| f == id))
            .map_or_else(|| tr!("All folders").to_string(), |(_, name)| name.clone());
        let filter_w = 420.0 * s;
        let mut clicked_filter = None;
        for (n, (focus, label)) in [
            (FavoritesFocus::Kind, tr!("Show: {what}", what = kind_label)),
            (
                FavoritesFocus::Folder,
                tr!("Folder: {what}", what = folder_label),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = Rect::from_min_size(
                screen_rect.min + Vec2::new(margin + n as f32 * (filter_w + 24.0 * s), filter_top),
                Vec2::new(filter_w, 70.0 * s),
            );
            let focused = view.focus == focus;
            theme::fill_box(
                painter,
                rect,
                CornerRadius::same((35.0 * s) as u8),
                if focused {
                    theme::accent()
                } else {
                    theme::tile()
                },
            );
            let font = FontId::proportional(28.0 * s);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                fit_text(
                    painter,
                    &format!("{label}  ▾"),
                    &font,
                    rect.width() - 40.0 * s,
                ),
                font,
                theme::on(focused),
            );
            let id = ui.make_persistent_id(("favorites-filter", n));
            if ui.interact(rect, id, Sense::click()).clicked() && !self.just_opened() {
                view.focus = focus;
                clicked_filter = Some(focus);
            }
        }
        let pressed_filter = clicked_filter.or(match view.focus {
            FavoritesFocus::Kind | FavoritesFocus::Folder if enter => {
                enter = false;
                Some(view.focus)
            }
            _ => None,
        });
        match pressed_filter {
            Some(FavoritesFocus::Kind) => {
                let at = FAVORITE_KINDS
                    .iter()
                    .position(|k| *k == view.kind)
                    .unwrap_or(0);
                view.kind = FAVORITE_KINDS[(at + 1) % FAVORITE_KINDS.len()];
                changed = true;
            }
            Some(FavoritesFocus::Folder) => {
                // All → each folder with favorites → all.
                let at = view
                    .folder
                    .as_ref()
                    .and_then(|id| view.folders.iter().position(|(f, _)| f == id));
                let next = at.map_or(0, |i| i + 1);
                view.folder = view.folders.get(next).map(|(id, _)| id.clone());
                changed = true;
            }
            _ => {}
        }

        // The list
        let selected = match view.focus {
            FavoritesFocus::Item(i) => Some(i),
            _ => None,
        };
        if let Some(i) = selected {
            if i < view.first {
                view.first = i;
            } else if i >= view.first + visible {
                view.first = i + 1 - visible;
            }
        }
        view.first = view.first.min(count.saturating_sub(visible));
        let mut selected_rect = None;
        let rows = view.items.clone().unwrap_or_default();
        if rows.is_empty() {
            let text = if view.kind.is_none() && view.folder.is_none() {
                tr!(
                    "Nothing starred yet: hold OK on a video, song or picture and choose “Add to favorites”"
                )
            } else {
                tr!("No favorites of this kind")
            };
            let font = FontId::proportional(30.0 * s);
            painter.text(
                screen_rect.min + Vec2::new(margin, list_top + 30.0 * s),
                Align2::LEFT_TOP,
                fit_text(painter, text, &font, screen_rect.width() - 2.0 * margin),
                font,
                theme::text_dim(),
            );
        }
        for (i, row) in rows.iter().enumerate().skip(view.first).take(visible) {
            let rect = Rect::from_min_size(
                screen_rect.min + Vec2::new(margin, list_top + (i - view.first) as f32 * row_h),
                Vec2::new(screen_rect.width() - 2.0 * margin, row_h - 10.0 * s),
            );
            let focused = selected == Some(i);
            theme::fill_box(
                painter,
                rect,
                CornerRadius::same((12.0 * s) as u8),
                if focused {
                    theme::accent()
                } else {
                    theme::tile()
                },
            );
            paint_entry_icon(
                painter,
                row.entry.kind,
                Pos2::new(rect.min.x + 45.0 * s, rect.center().y),
                20.0 * s,
            );
            // The name, and where it is (dimmer, on the right).
            let mut place = vec![row.folder_name.as_str()];
            place.extend(row.item.sub.iter().map(String::as_str));
            let place_font = FontId::proportional(22.0 * s);
            let place_text = fit_text(
                painter,
                &place.join("  ›  "),
                &place_font,
                rect.width() * 0.35,
            );
            painter.text(
                Pos2::new(rect.max.x - 30.0 * s, rect.center().y),
                Align2::RIGHT_CENTER,
                place_text,
                place_font,
                theme::on(focused).gamma_multiply(0.7),
            );
            let font = FontId::proportional(30.0 * s);
            painter.text(
                Pos2::new(rect.min.x + 90.0 * s, rect.center().y),
                Align2::LEFT_CENTER,
                fit_text(
                    painter,
                    &row.entry.name,
                    &font,
                    rect.width() * 0.6 - 90.0 * s,
                ),
                font,
                theme::on(focused),
            );
            if focused {
                selected_rect = Some(rect);
            }
            // A press waits for a long press (start options), like in the folder browser.
            let id = ui.make_persistent_id(("favorite", i));
            let response = ui.interact(rect, id, Sense::click());
            if !self.just_opened()
                && response.contains_pointer()
                && ui.ctx().input(|i| i.pointer.primary_pressed())
            {
                view.focus = FavoritesFocus::Item(i);
                self.start_hold(HoldTarget::Favorite(i));
            }
        }
        if enter && let Some(i) = selected {
            self.start_hold(HoldTarget::Favorite(i));
        }
        match self.follow_hold(selected.map(HoldTarget::Favorite)) {
            Some(Outcome::Short(HoldTarget::Favorite(i))) => open = Some((i, false)),
            Some(Outcome::Long(HoldTarget::Favorite(i))) => open = Some((i, true)),
            Some(Outcome::Holding(progress)) => {
                if let Some(rect) = selected_rect {
                    paint_hold_progress(painter, rect, s, progress);
                }
            }
            _ => {}
        }
        painter.text(
            Pos2::new(screen_rect.min.x + margin, screen_rect.max.y - 50.0 * s),
            Align2::LEFT_CENTER,
            tr!("Enter: open     Hold Enter: options     ↑: filters     Esc / Backspace: back"),
            FontId::proportional(22.0 * s),
            theme::text_dim(),
        );

        if keys.back || back_response.clicked() {
            self.hold = None;
            return; // home screen
        }
        if changed {
            view.first = 0;
            self.refresh_favorites(&mut view);
        }
        if let Some((i, long)) = open
            && let Some(row) = rows.get(i)
        {
            self.open_favorite(view, row, long);
            return;
        }
        self.screen = Screen::Favorites(view);
    }

    /// Open a favorite from its own folder (checked again by the folder browser's rules);
    /// back returns to the favorites.
    fn open_favorite(&mut self, view: Box<FavoritesView>, row: &FavoriteRow, long: bool) {
        let (config, _) = self.config();
        let Some(folder) = config.folders.iter().find(|f| f.id == row.item.folder) else {
            self.screen = Screen::Favorites(view);
            return;
        };
        let mut b = Browse::open(folder, row.item.sub.clone(), Some(&row.item.name));
        b.origin = Some(Origin::Favorites(view));
        match b.entries.iter().find(|e| e.name == row.item.name).cloned() {
            Some(entry) if entry.kind != EntryKind::Folder && long => self.entry_options(b, entry),
            Some(entry) if entry.kind != EntryKind::Folder => self.open_file(b, entry),
            _ => self.screen = Screen::Browse(b),
        }
    }
}

/// `curator-web` next to our own binary (development and installed layout), else in PATH.
fn find_web_helper() -> Option<PathBuf> {
    let name = "curator-web";
    let next_to_us = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|p| p.is_file());
    let found = next_to_us.or_else(|| {
        std::env::var_os("PATH")?
            .to_str()?
            .split(':')
            .map(|dir| PathBuf::from(dir).join(name))
            .find(|p| p.is_file())
    });
    if found.is_none() {
        log::warn!("{name} not found: websites can't be opened (cargo build -p curator-web)");
    }
    found
}

/// "kika.de" for a website tile.
fn website_domain(site: &crate::config::WebsiteSettings) -> String {
    match sites::rules_for(&site.url, site.allow_subdomains) {
        Ok(rules) => rules
            .first()
            .map(|r| r.to_arg().trim_start_matches("*.").to_string())
            .unwrap_or_default(),
        Err(_) => tr!("Invalid address").into(),
    }
}

/// What a website tile shows.
struct WebsiteTile<'a> {
    title: &'a str,
    subtitle: &'a str,
    available: bool,
    /// The website's logo; `None`: our globe icon.
    logo: Option<&'a egui::TextureHandle>,
}

fn paint_website_tile(painter: &egui::Painter, rect: Rect, s: f32, tile: &WebsiteTile, focus: f32) {
    let WebsiteTile {
        title,
        subtitle,
        available,
        logo,
    } = *tile;
    let alpha = if available { 1.0 } else { UNAVAILABLE_ALPHA };
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile().gamma_multiply(alpha));
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36);
    match logo {
        Some(texture) => {
            // On a light rounded plate: many logos are dark or transparent.
            let edge = rect.width() * 0.5;
            let plate = Rect::from_center_size(center, Vec2::splat(edge + 20.0 * s));
            painter.rect_filled(
                plate,
                CornerRadius::same((14.0 * s) as u8),
                Color32::from_rgb(0xf4, 0xf5, 0xf8).gamma_multiply(alpha),
            );
            let size = texture.size_vec2();
            let scale = (edge / size.x).min(edge / size.y);
            painter.image(
                texture.id(),
                Rect::from_center_size(center, size * scale),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE.gamma_multiply(alpha),
            );
        }
        None => paint_globe_icon(painter, center, rect.width() * 0.27, alpha),
    }
    paint_tile_texts(painter, rect, s, title, subtitle, alpha);
}

/// A TV channel or radio station: its logo on its plate (TV: wide, radio: square).
fn paint_channel_tile(
    painter: &egui::Painter,
    rect: Rect,
    s: f32,
    kind: ChannelKind,
    channel: &Channel,
    logo: Option<&egui::TextureHandle>,
    focus: f32,
) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.38);
    let (plate, padding) = match kind {
        ChannelKind::Tv => (
            Rect::from_center_size(center, Vec2::new(rect.width() - 44.0 * s, 190.0 * s)),
            26.0 * s,
        ),
        ChannelKind::Radio => (Rect::from_center_size(center, Vec2::splat(210.0 * s)), 0.0),
    };
    paint_logo_plate(
        painter,
        plate,
        channel,
        logo,
        padding,
        CornerRadius::same((14.0 * s) as u8),
        1.0,
    );
    paint_tile_texts(painter, rect, s, &channel.name, "", 1.0);
}

/// The channel's plate color, the logo fitted inside (`padding` around it); without a
/// logo, the name.
fn paint_logo_plate(
    painter: &egui::Painter,
    plate: Rect,
    channel: &Channel,
    logo: Option<&egui::TextureHandle>,
    padding: f32,
    radius: CornerRadius,
    alpha: f32,
) {
    let [r, g, b] = crate::broadcast::plate_rgb(&channel.plate);
    let color = Color32::from_rgb(r, g, b);
    painter.rect_filled(plate, radius, color.gamma_multiply(alpha));
    let inner = plate.shrink(padding);
    match logo {
        Some(texture) => {
            let size = texture.size_vec2();
            let scale = (inner.width() / size.x).min(inner.height() / size.y);
            let shown = Rect::from_center_size(inner.center(), size * scale);
            // Without padding the picture fills the plate: same rounded corners.
            let corners = if padding > 0.0 {
                CornerRadius::ZERO
            } else {
                radius
            };
            painter.add(
                egui::epaint::RectShape::filled(
                    shown,
                    corners,
                    Color32::WHITE.gamma_multiply(alpha),
                )
                .with_texture(
                    texture.id(),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                ),
            );
        }
        None => {
            let light = u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 150_000;
            let text = if light {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            let font = FontId::proportional(inner.height().min(inner.width()) * 0.22);
            painter.text(
                inner.center(),
                Align2::CENTER_CENTER,
                fit_text(painter, &channel.name, &font, inner.width() * 0.9),
                font,
                text.gamma_multiply(alpha),
            );
        }
    }
}

fn paint_program_tile(
    painter: &egui::Painter,
    rect: Rect,
    s: f32,
    name: &str,
    icon: crate::config::ProgramIcon,
    image: Option<&egui::TextureHandle>,
    focus: f32,
) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    match image {
        Some(texture) => {
            // The admin's own picture (box art, a screenshot …), whole, above the name.
            let area = Rect::from_min_max(
                rect.min + Vec2::splat(18.0 * s),
                Pos2::new(
                    rect.max.x - 18.0 * s,
                    rect.max.y - (TILE_TITLE_Y + 14.0) * s,
                ),
            );
            let size = texture.size_vec2();
            let scale = (area.width() / size.x).min(area.height() / size.y);
            painter.add(
                egui::epaint::RectShape::filled(
                    Rect::from_center_size(area.center(), size * scale),
                    CornerRadius::same((10.0 * s) as u8),
                    Color32::WHITE,
                )
                .with_texture(
                    texture.id(),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                ),
            );
        }
        None => {
            let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36);
            paint_program_icon(painter, center, rect.width() * 0.27, icon);
        }
    }
    paint_tile_texts(painter, rect, s, name, "", 1.0);
}

/// Our own simple icons, drawn from rectangles and circles around `center` (`r`: half size).
fn paint_program_icon(
    painter: &egui::Painter,
    center: Pos2,
    r: f32,
    icon: crate::config::ProgramIcon,
) {
    use crate::config::ProgramIcon as I;
    let at = |x: f32, y: f32| center + Vec2::new(x, y) * r;
    let block = |x: f32, y: f32, w: f32, h: f32, round: f32, color: Color32| {
        painter.rect_filled(
            Rect::from_center_size(at(x, y), Vec2::new(w, h) * r),
            CornerRadius::same((round * r) as u8),
            color,
        );
    };
    let dot = |x: f32, y: f32, size: f32, color: Color32| {
        painter.circle_filled(at(x, y), size * r, color);
    };
    let cross = |x: f32, y: f32, size: f32, color: Color32| {
        block(x, y, size, size * 0.34, 0.02, color);
        block(x, y, size * 0.34, size, 0.02, color);
    };
    let light = Color32::from_rgb(0xe8, 0xec, 0xf4);
    let dark = Color32::from_rgb(0x1d, 0x22, 0x30);
    let red = Color32::from_rgb(0xe5, 0x4b, 0x4b);
    let yellow = Color32::from_rgb(0xf2, 0xb9, 0x3b);
    let blue = Color32::from_rgb(0x3f, 0x8c, 0xe0);
    let green = Color32::from_rgb(0x4c, 0xc2, 0x8a);
    match icon {
        I::Gamepad => {
            block(0.0, 0.0, 2.0, 1.1, 0.42, light);
            cross(-0.5, 0.0, 0.6, dark);
            dot(0.4, 0.13, 0.15, red);
            dot(0.72, -0.13, 0.15, blue);
        }
        I::Joystick => {
            block(0.0, 0.72, 1.7, 0.5, 0.12, light);
            dot(0.55, 0.62, 0.12, red);
            block(0.0, 0.1, 0.18, 1.0, 0.04, dark);
            dot(0.0, -0.6, 0.38, red);
        }
        I::Computer => {
            block(0.0, -0.2, 1.9, 1.3, 0.12, light);
            block(0.0, -0.2, 1.6, 1.0, 0.04, dark);
            block(-0.55, -0.4, 0.3, 0.1, 0.0, green);
            block(-0.45, -0.15, 0.5, 0.1, 0.0, green);
            block(-0.6, 0.1, 0.12, 0.2, 0.0, green);
            block(0.0, 0.72, 1.3, 0.3, 0.06, light);
        }
        I::Handheld => {
            block(0.0, 0.0, 1.3, 2.0, 0.14, blue);
            block(0.0, -0.42, 0.98, 0.84, 0.05, dark);
            cross(-0.3, 0.55, 0.42, dark);
            dot(0.18, 0.62, 0.1, yellow);
            dot(0.42, 0.46, 0.1, yellow);
        }
        I::Floppy => {
            block(0.0, 0.0, 1.9, 1.9, 0.08, blue);
            block(0.05, -0.62, 1.0, 0.66, 0.02, light);
            block(0.3, -0.62, 0.22, 0.48, 0.0, blue);
            block(0.0, 0.42, 1.4, 1.0, 0.02, light);
            block(0.0, 0.25, 1.05, 0.06, 0.0, dark);
            block(0.0, 0.5, 1.05, 0.06, 0.0, dark);
        }
        I::App => {
            block(0.0, 0.0, 1.9, 1.9, 0.36, green);
            painter.add(egui::Shape::convex_polygon(
                vec![at(-0.3, -0.5), at(0.55, 0.0), at(-0.3, 0.5)],
                light,
                Stroke::NONE,
            ));
        }
    }
}

/// Our own globe icon: a circle with meridians and parallels.
fn paint_globe_icon(painter: &egui::Painter, center: Pos2, r: f32, alpha: f32) {
    let fill = Color32::from_rgb(0x2f, 0xa3, 0x8a).gamma_multiply(alpha);
    let line = Stroke::new(
        r * 0.06,
        Color32::from_rgb(0xd8, 0xf5, 0xee).gamma_multiply(alpha),
    );
    painter.circle_filled(center, r, fill);
    painter.circle_stroke(center, r, line);
    // Meridians: ellipses of decreasing width.
    for w in [0.35, 0.75] {
        let points: Vec<Pos2> = (0..=48)
            .map(|k| {
                let t = k as f32 / 48.0 * std::f32::consts::TAU;
                center + Vec2::new(t.cos() * r * w, t.sin() * r)
            })
            .collect();
        painter.add(egui::Shape::line(points, line));
    }
    painter.line_segment(
        [center - Vec2::new(0.0, r), center + Vec2::new(0.0, r)],
        line,
    );
    // Parallels
    for dy in [-0.5f32, 0.0, 0.5] {
        let half = r * (1.0 - dy * dy).sqrt();
        let y = center.y + dy * r;
        painter.line_segment(
            [Pos2::new(center.x - half, y), Pos2::new(center.x + half, y)],
            line,
        );
    }
}

/// Round button with our own padlock icon.
fn paint_lock_button(painter: &egui::Painter, rect: Rect, focused: bool, s: f32) {
    let r = rect.width() / 2.0;
    let c = rect.center();
    painter.circle_filled(
        c,
        r,
        if focused {
            theme::accent()
        } else {
            theme::tile()
        },
    );
    if focused {
        painter.circle_stroke(c, r, Stroke::new(3.0 * s, theme::text()));
    }
    // Body
    let body = Rect::from_center_size(c + Vec2::new(0.0, r * 0.18), Vec2::new(r * 0.9, r * 0.7));
    painter.rect_filled(body, CornerRadius::same((r * 0.12) as u8), theme::text());
    // Shackle: half circle above the body
    let sr = r * 0.28;
    let sc = Pos2::new(c.x, body.min.y);
    let points: Vec<Pos2> = (0..=20)
        .map(|k| {
            let t = std::f32::consts::PI * (1.0 + k as f32 / 20.0);
            sc + Vec2::new(t.cos() * sr, t.sin() * sr * 1.25)
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(r * 0.13, theme::text()),
    ));
    // Keyhole
    painter.circle_filled(
        body.center(),
        r * 0.09,
        if focused {
            theme::accent()
        } else {
            theme::tile()
        },
    );
}

/// Holding the power button: a ring fills around it until "log out" (3 s); then a hint with
/// a progress bar until "shut down" (8 s).
fn paint_power_hold(
    ctx: &egui::Context,
    ui: &egui::Ui,
    button: Rect,
    screen_rect: Rect,
    s: f32,
    held: Duration,
) {
    use crate::power::{LOG_OUT_AFTER, SHUT_DOWN_AFTER};
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        ui.make_persistent_id("power-hold"),
    ));
    let t = held.as_secs_f32();
    let log_out = LOG_OUT_AFTER.as_secs_f32();
    let ring = (t / log_out).min(1.0);
    let r = button.width() / 2.0 + 8.0 * s;
    let points: Vec<Pos2> = (0..=60)
        .map(|k| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * ring * k as f32 / 60.0;
            button.center() + Vec2::new(a.cos() * r, a.sin() * r)
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(6.0 * s, theme::accent()),
    ));
    if held < LOG_OUT_AFTER {
        return;
    }
    let progress = ((t - log_out) / (SHUT_DOWN_AFTER.as_secs_f32() - log_out)).clamp(0.0, 1.0);
    let rect = Rect::from_center_size(
        Pos2::new(screen_rect.center().x, screen_rect.max.y - 150.0 * s),
        Vec2::new(900.0 * s, 150.0 * s),
    );
    painter.rect_filled(
        rect,
        CornerRadius::same((16.0 * s) as u8),
        theme::scrim(225),
    );
    painter.text(
        Pos2::new(rect.center().x, rect.min.y + 36.0 * s),
        Align2::CENTER_CENTER,
        tr!("Release now: log out"),
        FontId::proportional(30.0 * s),
        theme::text(),
    );
    painter.text(
        Pos2::new(rect.center().x, rect.min.y + 76.0 * s),
        Align2::CENTER_CENTER,
        tr!("Keep holding: the computer will be shut down"),
        FontId::proportional(26.0 * s),
        Color32::from_rgb(0xff, 0xb4, 0x5c),
    );
    let bar = Rect::from_min_size(
        Pos2::new(rect.min.x + 40.0 * s, rect.max.y - 38.0 * s),
        Vec2::new(rect.width() - 80.0 * s, 14.0 * s),
    );
    let radius = CornerRadius::same((7.0 * s) as u8);
    painter.rect_filled(bar, radius, Color32::from_white_alpha(40));
    let mut filled = bar;
    filled.set_width(bar.width() * progress);
    painter.rect_filled(filled, radius, Color32::from_rgb(0xff, 0x6b, 0x5c));
}

/// The home screens button: two people.
/// A magnifying glass.
fn paint_search_button(painter: &egui::Painter, rect: Rect, focused: bool, s: f32) {
    let r = rect.width() / 2.0;
    let c = rect.center();
    painter.circle_filled(
        c,
        r,
        if focused {
            theme::accent()
        } else {
            theme::tile()
        },
    );
    if focused {
        painter.circle_stroke(c, r, Stroke::new(3.0 * s, theme::text()));
    }
    let color = theme::on(focused);
    let lens = c + Vec2::new(-0.1 * r, -0.1 * r);
    painter.circle_stroke(lens, 0.3 * r, Stroke::new(0.1 * r, color));
    let d = 0.3 * r / std::f32::consts::SQRT_2;
    painter.line_segment(
        [lens + Vec2::splat(d), c + Vec2::splat(0.42 * r)],
        Stroke::new(0.13 * r, color),
    );
}

/// The AirPlay button: a screen with a triangle below it (our own drawing); lit when on.
fn paint_airplay_button(painter: &egui::Painter, rect: Rect, focused: bool, on: bool, s: f32) {
    let r = rect.width() / 2.0;
    let c = rect.center();
    let fill = if focused {
        theme::accent()
    } else if on {
        Color32::from_rgb(0x2e, 0x9e, 0x5b)
    } else {
        theme::tile()
    };
    painter.circle_filled(c, r, fill);
    if focused {
        painter.circle_stroke(c, r, Stroke::new(3.0 * s, theme::text()));
    }
    let ink = if on || focused {
        Color32::WHITE
    } else {
        theme::text()
    };
    let stroke = Stroke::new((0.08 * r).max(2.0), ink);
    // The screen, open at the bottom middle where the triangle sits.
    let screen = Rect::from_center_size(c + Vec2::new(0.0, -0.12 * r), Vec2::new(1.0 * r, 0.7 * r));
    let gap = 0.24 * r;
    let (l, t, rt, b) = (screen.min.x, screen.min.y, screen.max.x, screen.max.y);
    painter.add(egui::Shape::line(
        vec![
            Pos2::new(c.x - gap, b),
            Pos2::new(l, b),
            Pos2::new(l, t),
            Pos2::new(rt, t),
            Pos2::new(rt, b),
            Pos2::new(c.x + gap, b),
        ],
        stroke,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(c.x, b - 0.16 * r),
            Pos2::new(c.x + 0.3 * r, c.y + 0.5 * r),
            Pos2::new(c.x - 0.3 * r, c.y + 0.5 * r),
        ],
        ink,
        Stroke::NONE,
    ));
}

fn paint_screens_button(painter: &egui::Painter, rect: Rect, focused: bool, s: f32) {
    let r = rect.width() / 2.0;
    let c = rect.center();
    painter.circle_filled(
        c,
        r,
        if focused {
            theme::accent()
        } else {
            theme::tile()
        },
    );
    if focused {
        painter.circle_stroke(c, r, Stroke::new(3.0 * s, theme::text()));
    }
    for (dx, size) in [(-0.22, 0.85), (0.22, 1.0)] {
        let head = c + Vec2::new(dx * r, -0.2 * r * size);
        painter.circle_filled(head, 0.16 * r * size, theme::text());
        let body = Rect::from_center_size(
            c + Vec2::new(dx * r, 0.28 * r),
            Vec2::new(0.42 * r * size, 0.32 * r * size),
        );
        painter.rect_filled(
            body,
            CornerRadius {
                nw: (0.2 * r) as u8,
                ne: (0.2 * r) as u8,
                sw: 2,
                se: 2,
            },
            theme::text(),
        );
    }
}

/// The exit button: the power-off symbol (a ring open at the top, a line through the gap).
fn paint_power_button(painter: &egui::Painter, rect: Rect, focused: bool, s: f32) {
    let r = rect.width() / 2.0;
    let c = rect.center();
    painter.circle_filled(
        c,
        r,
        if focused {
            theme::accent()
        } else {
            theme::tile()
        },
    );
    if focused {
        painter.circle_stroke(c, r, Stroke::new(3.0 * s, theme::text()));
    }
    let stroke = Stroke::new(r * 0.13, theme::text());
    let ring = r * 0.45;
    // From 1 o'clock clockwise round to 11 o'clock (the gap is at the top).
    let gap = 0.75_f32;
    let points: Vec<Pos2> = (0..=40)
        .map(|k| {
            let t = -std::f32::consts::FRAC_PI_2
                + gap
                + (std::f32::consts::TAU - 2.0 * gap) * k as f32 / 40.0;
            c + Vec2::new(t.cos() * ring, t.sin() * ring)
        })
        .collect();
    painter.add(egui::Shape::line(points, stroke));
    painter.line_segment(
        [
            c + Vec2::new(0.0, -ring * 1.25),
            c + Vec2::new(0.0, -ring * 0.05),
        ],
        stroke,
    );
}

/// A large "‹ Back" button for mouse/touch (no keyboard needed). Register it (`back_button`)
/// after other click areas so it lies on top of them; paint it (`paint_back_button`) last.
fn back_button(ui: &egui::Ui, screen_rect: Rect, s: f32) -> (Rect, egui::Response) {
    let rect = Rect::from_min_size(
        screen_rect.min + Vec2::new(60.0 * s, 44.0 * s),
        Vec2::new(160.0 * s, 68.0 * s),
    );
    let response = ui.interact(rect, ui.make_persistent_id("back-button"), Sense::click());
    (rect, response)
}

fn paint_back_button(painter: &egui::Painter, rect: Rect, hovered: bool, s: f32) {
    let fill = if hovered {
        theme::accent()
    } else {
        Color32::from_rgba_unmultiplied(0x2e, 0x33, 0x45, 230)
    };
    painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0) as u8), fill);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        tr!("‹  Back"),
        FontId::proportional(28.0 * s),
        theme::text(),
    );
}

/// Ask a player to quit (SIGTERM): mpv/VLC exit cleanly, so mpv still reports its last
/// position to the resume monitor. `poll_background` kills it if it doesn't exit in time.
/// Replace this process with the program we were started as, same arguments.
fn exec_self() -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let program = match restart_program(std::env::args_os().next(), std::env::current_exe().ok()) {
        Some(p) => p,
        None => return std::io::Error::other("don't know which program to start"),
    };
    log::info!("restarting as {}", program.to_string_lossy());
    std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .exec()
}

/// The program to start again: how we were started (`argv[0]`: the kiosk uses the installed
/// path; a bare name is looked up in `PATH` again). Not `/proc/self/exe`: after an update
/// it names the deleted old file, in its old folder (`/opt/curator.old/… (deleted)`).
fn restart_program(
    argv0: Option<std::ffi::OsString>,
    current_exe: Option<PathBuf>,
) -> Option<std::ffi::OsString> {
    argv0
        .filter(|a| !a.is_empty())
        .or_else(|| current_exe.map(PathBuf::into_os_string))
}

/// Stop a player: RetroArch quits when told to, so that it can save; others get a signal.
fn stop_child(child: &mut Child) {
    if !player::ask_to_stop(child) {
        stop_player(child.id());
    }
}

fn stop_player(pid: u32) {
    log::info!("stopping player (pid {pid})");
    // A program is its own process group: also what its script started.
    if player::signal_group(pid, libc::SIGTERM) {
        return;
    }
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: plain kill(2) on our own child process.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

/// "Videos · Pictures" for a folder tile.
fn folder_kinds(folder: &FolderSettings) -> String {
    let mut kinds: Vec<String> = Vec::new();
    for (on, name) in [
        (folder.video, tr!("Videos")),
        (folder.audio, tr!("Music")),
        (folder.images, tr!("Pictures")),
    ] {
        if on {
            kinds.push(name.into());
        }
    }
    kinds.join(" · ")
}

fn paint_folder_tile(
    painter: &egui::Painter,
    rect: Rect,
    s: f32,
    title: &str,
    subtitle: &str,
    available: bool,
    focus: f32,
) {
    let alpha = if available { 1.0 } else { UNAVAILABLE_ALPHA };
    let c = |col: Color32| col.gamma_multiply(alpha);
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, c(theme::tile()));
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36);
    paint_folder_icon(painter, center, rect.width() * 0.58, alpha);
    paint_tile_texts(painter, rect, s, title, subtitle, alpha);
}

/// The tiles of the "Games" row, in order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GameTile {
    Pong,
    Bricks,
    Blocks,
    Dodger,
}

fn game_tiles(games: &crate::config::GameSettings) -> Vec<GameTile> {
    let mut tiles = Vec::new();
    if games.pong.enabled {
        tiles.push(GameTile::Pong);
    }
    if games.bricks.enabled {
        tiles.push(GameTile::Bricks);
    }
    if games.blocks.enabled {
        tiles.push(GameTile::Blocks);
    }
    if games.dodger.enabled {
        tiles.push(GameTile::Dodger);
    }
    tiles
}

/// Letters typed this frame (for a player's name), Backspace, and whether Space was pressed.
fn typed_letters(ctx: &egui::Context) -> (Vec<char>, bool, bool) {
    ctx.input(|i| {
        let typed = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Text(t) => Some(t.chars()),
                _ => None,
            })
            .flatten()
            .collect();
        (
            typed,
            i.key_pressed(Key::Backspace),
            i.key_pressed(Key::Space),
        )
    })
}

/// The Block Stacker tile: a stack of round tiles and a falling piece.
/// The Star Dodger tile: stars, a falling ball and the striped ball.
fn paint_dodger_tile(painter: &egui::Painter, rect: Rect, s: f32, focus: f32) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let w = rect.width() * 0.62;
    let field = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36),
        Vec2::new(w, w * 3.0 / 4.0),
    );
    painter.rect_filled(field, 0.0, Color32::from_rgb(0x0d, 0x06, 0x24));
    let u = field.width() / 32.0;
    let dot = |x: f32, y: f32, color| {
        painter.rect_filled(
            Rect::from_min_size(field.min + Vec2::new(x * u, y * u), Vec2::splat(u)),
            0.0,
            color,
        );
    };
    for (x, y) in [
        (3.0, 3.0),
        (27.0, 5.0),
        (12.0, 9.0),
        (29.0, 15.0),
        (5.0, 18.0),
        (18.0, 2.0),
    ] {
        dot(x, y, Color32::from_rgb(0xff, 0xf6, 0xe0));
    }
    let ball = |cx: f32, cy: f32, r: i32, color: &dyn Fn(i32) -> Color32| {
        for dy in -r..=r {
            let half = crate::dodger::row_half(r, dy);
            painter.rect_filled(
                Rect::from_min_size(
                    field.min + Vec2::new((cx - half as f32) * u, (cy + dy as f32) * u),
                    Vec2::new((2 * half + 1) as f32 * u, u),
                ),
                0.0,
                color(dy),
            );
        }
    };
    ball(20.0, 8.0, 3, &|_| Color32::from_rgb(0xff, 0x4f, 0xa8));
    let stripes = [
        Color32::WHITE,
        Color32::from_rgb(0xff, 0xe6, 0x4a),
        Color32::from_rgb(0x35, 0xd8, 0xff),
    ];
    ball(11.0, 19.0, 4, &|dy| stripes[((dy + 8) / 2) as usize % 3]);
    paint_tile_texts(
        painter,
        rect,
        s,
        tr!("Star Dodger"),
        tr!("Dodge the falling balls"),
        1.0,
    );
}

fn paint_blocks_tile(painter: &egui::Painter, rect: Rect, s: f32, focus: f32) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let w = rect.width() * 0.62;
    let field = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36),
        Vec2::new(w, w * 9.0 / 16.0),
    );
    painter.rect_filled(
        field,
        CornerRadius::same((8.0 * s) as u8),
        Color32::from_rgb(0x1d, 0x1a, 0x30),
    );
    let unit = field.height() / 7.0;
    let (teal, gold, violet) = (
        Color32::from_rgb(0x4f, 0xd1, 0xc5),
        Color32::from_rgb(0xf6, 0xc4, 0x5a),
        Color32::from_rgb(0xb3, 0x88, 0xff),
    );
    let cells = [
        (0.0, 6.0, teal),
        (1.0, 6.0, teal),
        (2.0, 6.0, violet),
        (3.0, 6.0, violet),
        (5.0, 6.0, gold),
        (6.0, 6.0, gold),
        (7.0, 6.0, teal),
        (2.0, 5.0, violet),
        (6.0, 5.0, gold),
        (4.0, 1.0, gold),
        (4.0, 2.0, gold),
        (5.0, 2.0, gold),
        (4.0, 3.0, gold),
    ];
    let left = field.center().x - 4.0 * unit;
    for (x, y, color) in cells {
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(left + x * unit, field.min.y + y * unit),
                Vec2::splat(unit),
            )
            .shrink(unit * 0.08),
            CornerRadius::same((unit * 0.28) as u8),
            color,
        );
    }
    paint_tile_texts(
        painter,
        rect,
        s,
        tr!("Block Stacker"),
        tr!("Game for 1 or 2 players"),
        1.0,
    );
}

/// The Brick Breaker tile: rows of bricks, a paddle and the ball.
fn paint_bricks_tile(painter: &egui::Painter, rect: Rect, s: f32, focus: f32) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let w = rect.width() * 0.62;
    let field = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36),
        Vec2::new(w, w * 9.0 / 16.0),
    );
    painter.rect_filled(
        field,
        CornerRadius::same((8.0 * s) as u8),
        Color32::from_rgb(0x12, 0x18, 0x28),
    );
    let colors = [
        Color32::from_rgb(0x1d, 0x4f, 0xb8),
        Color32::from_rgb(0x3d, 0x8b, 0xff),
        Color32::from_rgb(0x9a, 0xd8, 0xff),
    ];
    let bw = field.width() / 7.0;
    for (row, color) in colors.iter().enumerate() {
        for col in 0..7 {
            if row == 2 && col % 3 == 1 {
                continue;
            }
            let min = field.min + Vec2::new(col as f32 * bw, (row as f32 + 0.6) * bw * 0.45);
            painter.rect_filled(
                Rect::from_min_size(min, Vec2::new(bw, bw * 0.45)).shrink(1.5 * s),
                CornerRadius::same(2),
                *color,
            );
        }
    }
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(field.center().x - bw * 0.6, field.max.y - bw * 0.35),
            Vec2::new(bw * 1.6, bw * 0.22),
        ),
        CornerRadius::same(3),
        theme::text(),
    );
    painter.circle_filled(
        Pos2::new(field.center().x + bw * 0.4, field.center().y + bw * 0.5),
        bw * 0.16,
        Color32::from_rgb(0xff, 0xe0, 0x6a),
    );
    paint_tile_texts(
        painter,
        rect,
        s,
        tr!("Brick Breaker"),
        tr!("Clear the walls of bricks"),
        1.0,
    );
}

/// The Ping Pong tile: a small field with paddles and ball.
fn paint_pong_tile(painter: &egui::Painter, rect: Rect, s: f32, focus: f32) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let w = rect.width() * 0.62;
    let field = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36),
        Vec2::new(w, w * 9.0 / 16.0),
    );
    painter.rect_filled(
        field,
        CornerRadius::same((8.0 * s) as u8),
        Color32::from_rgb(0x10, 0x24, 0x3a),
    );
    let u = field.width() / 16.0;
    for i in 0..5 {
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(
                    field.center().x - 0.05 * u,
                    field.min.y + (i as f32 * 2.0 + 0.5) * u * 0.9,
                ),
                Vec2::new(0.1 * u, 0.9 * u),
            ),
            0.0,
            Color32::from_white_alpha(60),
        );
    }
    let paddle = |x: f32, y: f32, color| {
        painter.rect_filled(
            Rect::from_center_size(
                field.min + Vec2::new(x * u, y * u),
                Vec2::new(0.4 * u, 2.2 * u),
            ),
            CornerRadius::same((0.2 * u) as u8),
            color,
        );
    };
    paddle(1.0, 3.2, Color32::from_rgb(0x5c, 0xc8, 0xff));
    paddle(15.0, 5.6, Color32::from_rgb(0xff, 0xa0, 0x5c));
    painter.circle_filled(
        field.min + Vec2::new(10.5 * u, 3.6 * u),
        0.35 * u,
        theme::text(),
    );
    paint_tile_texts(
        painter,
        rect,
        s,
        tr!("Ping Pong"),
        tr!("Game for 1 or 2 players"),
        1.0,
    );
}

/// A folder: tab plus body, `width` wide, centered on `center`.
/// The "Favorites" tile (first in the folders row).
fn paint_favorites_tile(painter: &egui::Painter, rect: Rect, s: f32, subtitle: &str, focus: f32) {
    let rect = rect.expand(focus * 12.0 * s);
    let radius = CornerRadius::same((18.0 * s) as u8);
    theme::fill_box(painter, rect, radius, theme::tile());
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36);
    paint_star(
        painter,
        center,
        rect.width() * 0.26,
        Color32::from_rgb(0xf2, 0xb5, 0x44),
    );
    paint_tile_texts(painter, rect, s, tr!("Favorites"), subtitle, 1.0);
}

/// A filled five-pointed star (a triangle fan: a star isn't convex).
fn paint_star(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    for k in 0..10 {
        let radius = if k % 2 == 0 { r } else { r * 0.42 };
        let angle = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
        mesh.colored_vertex(center + radius * Vec2::angled(angle), color);
    }
    for k in 0..10u32 {
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % 10);
    }
    painter.add(mesh);
}

fn paint_folder_icon(painter: &egui::Painter, center: Pos2, width: f32, alpha: f32) {
    let c = |col: Color32| col.gamma_multiply(alpha);
    let h = width * 0.72;
    let body = Rect::from_center_size(
        center + Vec2::new(0.0, h * 0.08),
        Vec2::new(width, h * 0.84),
    );
    let tab = Rect::from_min_size(
        Pos2::new(body.min.x, body.min.y - h * 0.14),
        Vec2::new(width * 0.42, h * 0.24),
    );
    let r = CornerRadius::same((width * 0.06) as u8);
    painter.rect_filled(tab, r, c(Color32::from_rgb(0xd9, 0x9a, 0x2b)));
    painter.rect_filled(body, r, c(Color32::from_rgb(0xf2, 0xb5, 0x44)));
    painter.rect_filled(
        Rect::from_min_size(body.min, Vec2::new(body.width(), body.height() * 0.18)),
        r,
        c(Color32::from_rgb(0xf6, 0xc6, 0x66)),
    );
}

/// Small icon for a browser entry, `r` is roughly the half size.
fn paint_entry_icon(painter: &egui::Painter, kind: EntryKind, center: Pos2, r: f32) {
    let stroke = Stroke::new((r * 0.12).max(1.5), theme::text());
    match kind {
        EntryKind::Folder => paint_folder_icon(painter, center, r * 2.0, 1.0),
        EntryKind::Video => {
            let frame = Rect::from_center_size(center, Vec2::new(r * 2.0, r * 1.5));
            painter.rect_stroke(
                frame,
                CornerRadius::same((r * 0.2) as u8),
                stroke,
                StrokeKind::Middle,
            );
            let tri = vec![
                center + Vec2::new(-r * 0.3, -r * 0.4),
                center + Vec2::new(r * 0.45, 0.0),
                center + Vec2::new(-r * 0.3, r * 0.4),
            ];
            painter.add(egui::Shape::convex_polygon(
                tri,
                theme::text(),
                Stroke::NONE,
            ));
        }
        EntryKind::Audio => {
            let head = center + Vec2::new(-r * 0.35, r * 0.55);
            painter.circle_filled(head, r * 0.35, theme::text());
            let top = center + Vec2::new(r * 0.0, -r * 0.8);
            painter.line_segment([head + Vec2::new(r * 0.33, 0.0), top], stroke);
            painter.line_segment([top, top + Vec2::new(r * 0.55, r * 0.3)], stroke);
        }
        EntryKind::Image => {
            let frame = Rect::from_center_size(center, Vec2::new(r * 2.0, r * 1.6));
            painter.rect_stroke(
                frame,
                CornerRadius::same((r * 0.15) as u8),
                stroke,
                StrokeKind::Middle,
            );
            painter.circle_filled(
                center + Vec2::new(r * 0.45, -r * 0.35),
                r * 0.2,
                theme::text(),
            );
            let hill = vec![
                Pos2::new(frame.min.x + r * 0.2, frame.max.y - r * 0.2),
                Pos2::new(center.x - r * 0.2, center.y - r * 0.2),
                Pos2::new(center.x + r * 0.5, frame.max.y - r * 0.2),
            ];
            painter.add(egui::Shape::convex_polygon(
                hill,
                theme::text(),
                Stroke::NONE,
            ));
        }
    }
}

fn paint_bluray_tile(painter: &egui::Painter, rect: Rect, s: f32, tile: &BlurayTile, focus: f32) {
    let alpha = if tile.available {
        1.0
    } else {
        UNAVAILABLE_ALPHA
    };
    let c = |col: Color32| col.gamma_multiply(alpha);
    let rect = rect.expand(focus * 12.0 * s);
    theme::fill_box(
        painter,
        rect,
        CornerRadius::same((18.0 * s) as u8),
        c(theme::tile()),
    );
    if focus > 0.0 {
        painter.rect_stroke(
            rect,
            CornerRadius::same((18.0 * s) as u8),
            Stroke::new(4.0 * s, theme::accent().gamma_multiply(focus)),
            StrokeKind::Outside,
        );
    }
    let center = Pos2::new(rect.center().x, rect.min.y + rect.height() * 0.36);
    paint_disc_icon(painter, center, rect.width() * 0.30, alpha);
    paint_tile_texts(painter, rect, s, &tile.title, &tile.subtitle, alpha);
    if let Some(f) = tile.progress {
        // Bar plus a fixed spot for the percentage, so the text above never moves.
        let pct_width = 62.0 * s;
        let track = Rect::from_min_size(
            Pos2::new(rect.min.x + 30.0 * s, rect.max.y - 32.0 * s),
            Vec2::new(rect.width() - 60.0 * s - pct_width, 8.0 * s),
        );
        let radius = CornerRadius::same((4.0 * s) as u8);
        painter.rect_filled(track, radius, c(Color32::from_rgb(0x3a, 0x40, 0x55)));
        let mut bar = track;
        bar.set_width(track.width() * f.clamp(0.0, 1.0));
        painter.rect_filled(bar, radius, c(theme::accent()));
        painter.text(
            Pos2::new(rect.max.x - 30.0 * s, track.center().y),
            Align2::RIGHT_CENTER,
            percent(f),
            FontId::proportional(20.0 * s),
            c(theme::text_dim()),
        );
    }
}

/// Title and subtitle of a tile, in fixed sizes; too long text ends with "…".
fn paint_tile_texts(
    painter: &egui::Painter,
    rect: Rect,
    s: f32,
    title: &str,
    subtitle: &str,
    alpha: f32,
) {
    let max_width = rect.width() - 30.0 * s;
    for (text, size, y, color) in [
        (title, TILE_TITLE_FONT, TILE_TITLE_Y, theme::text()),
        (
            subtitle,
            TILE_SUBTITLE_FONT,
            TILE_SUBTITLE_Y,
            theme::text_dim(),
        ),
    ] {
        let font = FontId::proportional(size * s);
        painter.text(
            Pos2::new(rect.center().x, rect.max.y - y * s),
            Align2::CENTER_TOP,
            fit_text(painter, text, &font, max_width),
            font,
            color.gamma_multiply(alpha),
        );
    }
}

fn percent(fraction: f32) -> String {
    format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).round() as u32)
}

/// Our own optical disc icon (not the Blu-ray logo): a shiny disc with a blue tint.
fn paint_disc_icon(painter: &egui::Painter, center: Pos2, r: f32, alpha: f32) {
    let c = |col: Color32| col.gamma_multiply(alpha);
    painter.circle_filled(center, r, c(Color32::from_rgb(0x1d, 0x5f, 0xd6)));
    painter.circle_filled(center, r * 0.93, c(Color32::from_rgb(0x5a, 0x9c, 0xf5)));
    painter.circle_filled(center, r * 0.75, c(Color32::from_rgb(0x8d, 0xbd, 0xfa)));
    painter.circle_filled(center, r * 0.55, c(Color32::from_rgb(0xb9, 0xd6, 0xfc)));
    painter.circle_filled(center, r * 0.32, c(Color32::from_rgb(0xdc, 0xe4, 0xf0)));
    painter.circle_filled(center, r * 0.12, c(theme::tile()));
    // highlight
    let hl = Color32::from_rgba_unmultiplied(255, 255, 255, 60).gamma_multiply(alpha);
    painter.circle_stroke(center, r * 0.85, Stroke::new(r * 0.04, hl));
}

/// One row of a menu.
#[derive(Clone)]
pub struct MenuItem {
    label: String,
    hint: String,
    enabled: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
            enabled: true,
        }
    }
}

/// The disc start menu. Returns the index of a clicked option.
#[allow(clippy::too_many_arguments)]
fn paint_chooser(
    ui: &egui::Ui,
    painter: &egui::Painter,
    screen: Rect,
    s: f32,
    tile: &BlurayTile,
    list: &[Choice],
    selected: usize,
    scan_ready: bool,
) -> Option<usize> {
    let has_resume = list.iter().any(|c| matches!(c, Choice::Resume(_)));
    let items: Vec<MenuItem> = list
        .iter()
        .map(|choice| {
            let waiting = matches!(choice, Choice::Resume(_) | Choice::MainMovie) && !scan_ready;
            let mut item = match choice {
                Choice::Resume(pos) => MenuItem::new(
                    tr!("Resume from {time}", time = resume::format_time(*pos)),
                    tr!("Continues where you stopped"),
                ),
                Choice::MainMovie if has_resume => MenuItem::new(
                    tr!("Play from beginning"),
                    tr!("Starts the movie from the start"),
                ),
                Choice::MainMovie => {
                    MenuItem::new(tr!("Play movie"), tr!("Starts the main movie right away"))
                }
                Choice::DiscMenu => MenuItem::new(
                    tr!("Disc menu"),
                    tr!("Starts the disc like a normal player"),
                ),
                Choice::Eject => MenuItem::new(tr!("Eject disc"), tr!("Opens the tray")),
                Choice::Back => MenuItem::new(tr!("Back"), ""),
            };
            if waiting {
                item.hint = match tile.progress {
                    Some(f) => format!("{} {}", tile.subtitle, percent(f)),
                    None => tile.subtitle.clone(),
                };
                item.enabled = false;
            }
            item
        })
        .collect();
    paint_menu(ui, painter, screen, s, &tile.title, &items, selected)
}

/// A centered menu panel. Returns the index of a clicked option.
pub fn paint_menu(
    ui: &egui::Ui,
    painter: &egui::Painter,
    screen: Rect,
    s: f32,
    title: &str,
    items: &[MenuItem],
    selected: usize,
) -> Option<usize> {
    const ROW_STEP: f32 = 105.0;
    painter.rect_filled(screen, 0.0, theme::scrim(190));
    // A long list (e.g. a film's subtitles) scrolls with the selection.
    let fits = (((screen.height() / s - 240.0) / ROW_STEP).floor() as usize).max(1);
    let shown = items.len().min(fits);
    let first = selected.saturating_sub(shown / 2).min(items.len() - shown);
    let height = 150.0 + shown as f32 * ROW_STEP + 30.0;
    let panel = Rect::from_center_size(screen.center(), Vec2::new(720.0 * s, height * s));
    theme::fill_box(
        painter,
        panel,
        CornerRadius::same((24.0 * s) as u8),
        theme::tile(),
    );
    painter.text(
        Pos2::new(panel.center().x, panel.min.y + 50.0 * s),
        Align2::CENTER_TOP,
        fit_text(
            painter,
            title,
            &FontId::proportional(40.0 * s),
            panel.width() - 60.0 * s,
        ),
        FontId::proportional(40.0 * s),
        theme::text(),
    );
    let mut clicked = None;
    for (i, item) in items.iter().enumerate().skip(first).take(shown) {
        let row = Rect::from_min_size(
            Pos2::new(
                panel.min.x + 60.0 * s,
                panel.min.y + (150.0 + (i - first) as f32 * ROW_STEP) * s,
            ),
            Vec2::new(panel.width() - 120.0 * s, (ROW_STEP - 15.0) * s),
        );
        let fill = if i == selected {
            theme::accent()
        } else {
            theme::row()
        };
        let alpha = if item.enabled { 1.0 } else { 0.45 };
        theme::fill_box(
            painter,
            row,
            CornerRadius::same((14.0 * s) as u8),
            fill.gamma_multiply(alpha),
        );
        let has_hint = !item.hint.is_empty();
        painter.text(
            Pos2::new(
                row.min.x + 30.0 * s,
                row.center().y - if has_hint { 14.0 * s } else { 0.0 },
            ),
            Align2::LEFT_CENTER,
            &item.label,
            FontId::proportional(32.0 * s),
            theme::on(i == selected).gamma_multiply(alpha),
        );
        if has_hint {
            painter.text(
                Pos2::new(row.min.x + 30.0 * s, row.center().y + 22.0 * s),
                Align2::LEFT_CENTER,
                &item.hint,
                FontId::proportional(20.0 * s),
                theme::on(i == selected).gamma_multiply(0.75 * alpha),
            );
        }
        if ui
            .interact(row, ui.make_persistent_id(("menu", i)), Sense::click())
            .clicked()
            && item.enabled
        {
            clicked = Some(i);
        }
    }
    // More above / below.
    let dots = |y: f32| {
        painter.text(
            Pos2::new(panel.center().x, y),
            Align2::CENTER_CENTER,
            "• • •",
            FontId::proportional(20.0 * s),
            theme::text_dim(),
        )
    };
    if first > 0 {
        dots(panel.min.y + 132.0 * s);
    }
    if first + shown < items.len() {
        dots(panel.max.y - 20.0 * s);
    }
    clicked
}

/// A long press's progress: a bar along the bottom of the tile / row.
fn paint_hold_progress(painter: &egui::Painter, rect: Rect, s: f32, progress: f32) {
    let shown = crate::long_press::shown_progress(progress);
    if shown <= 0.0 {
        return;
    }
    let track = Rect::from_min_size(
        Pos2::new(rect.min.x + 20.0 * s, rect.max.y - 12.0 * s),
        Vec2::new(rect.width() - 40.0 * s, 5.0 * s),
    );
    let radius = CornerRadius::same((2.5 * s) as u8);
    painter.rect_filled(track, radius, Color32::from_white_alpha(50));
    let mut bar = track;
    bar.set_width(track.width() * shown);
    painter.rect_filled(bar, radius, theme::text());
}

fn paint_overlay(painter: &egui::Painter, screen: Rect, s: f32, title: &str, body: &str) {
    painter.rect_filled(screen, 0.0, theme::scrim(200));
    painter.text(
        screen.center() - Vec2::new(0.0, 40.0 * s),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(44.0 * s),
        theme::text(),
    );
    for (i, line) in body.lines().enumerate() {
        painter.text(
            screen.center() + Vec2::new(0.0, (30.0 + i as f32 * 34.0) * s),
            Align2::CENTER_CENTER,
            line,
            FontId::proportional(26.0 * s),
            theme::text_dim(),
        );
    }
}

/// Shorten `text` with "…" so that it fits into `max_width` (measured with the real font).
fn fit_text(painter: &egui::Painter, text: &str, font: &FontId, max_width: f32) -> String {
    let width = |t: String| {
        painter
            .layout_no_wrap(t, font.clone(), theme::text())
            .size()
            .x
    };
    if width(text.to_string()) <= max_width {
        return text.to_string();
    }
    // Binary search for the longest prefix that still fits together with "…".
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect();
        if width(format!("{}…", candidate.trim_end())) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let cut: String = chars[..lo].iter().collect();
    format!("{}…", cut.trim_end())
}

fn elide(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max_chars - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_uses_how_we_were_started() {
        let installed = std::ffi::OsString::from("/opt/curator/bin/curator");
        let deleted = PathBuf::from("/opt/curator.old/bin/curator (deleted)");
        assert_eq!(
            restart_program(Some(installed.clone()), Some(deleted.clone())),
            Some(installed)
        );
        // Started by name: found in PATH again.
        assert_eq!(
            restart_program(Some("curator".into()), Some(deleted.clone())),
            Some("curator".into())
        );
        assert_eq!(
            restart_program(Some("".into()), Some(deleted.clone())),
            Some(deleted.into_os_string())
        );
        assert_eq!(restart_program(None, None), None);
    }
}
