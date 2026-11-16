//! TV channels and radio stations of the German public broadcasters ("TV" and "Radio" rows).
//!
//! The list (`assets/broadcast/channels.json`: name, stream address, logo plate) and the logos
//! (`assets/broadcast/logos/{tv,radio}/<id>.png`) are part of the program: nothing is fetched
//! except the streams themselves, which mpv plays. Each home screen chooses which ones it
//! shows (`tv` / `radio` in config.json: ids, in this order); ids that the list doesn't
//! know (any more) are skipped.
//!
//! TV: mpv fullscreen with a generated Lua script (`tv_script`) that switches channels with
//! up / down, next / previous and channel up / down, around the list, and shows a hint when
//! a channel can't be played. Radio: the built-in player screen (`audio::AudioPlayer`).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// One TV channel or radio station.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub id: String,
    pub name: String,
    /// For the admin panel's list ("Nationwide", "WDR", …).
    pub group: String,
    /// The stream (HLS for TV, MP3/AAC or HLS for radio).
    pub url: String,
    /// `#RRGGBB` behind the logo.
    pub plate: String,
    /// Where the logo was downloaded from (to fetch it again).
    #[allow(dead_code)]
    pub logo_source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub tv: Vec<Channel>,
    pub radio: Vec<Channel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Tv,
    Radio,
}

pub fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/broadcast/channels.json"))
            .expect("the built-in channel list is valid (checked by the tests)")
    })
}

impl Kind {
    pub fn channels(self) -> &'static [Channel] {
        match self {
            Kind::Tv => &catalog().tv,
            Kind::Radio => &catalog().radio,
        }
    }
}

/// The configured ids that the list knows, in the configured order.
pub fn selected(kind: Kind, ids: &[String]) -> Vec<&'static Channel> {
    let all = kind.channels();
    ids.iter()
        .filter_map(|id| all.iter().find(|c| c.id == *id))
        .collect()
}

macro_rules! logos {
    ($dir:literal: $($id:literal),* $(,)?) => {
        &[$(($id, include_bytes!(concat!("../assets/broadcast/logos/", $dir, "/", $id, ".png")) as &[u8])),*]
    };
}

static TV_LOGOS: &[(&str, &[u8])] = logos!("tv":
    "das-erste", "zdf", "kika", "3sat", "arte", "arte-fr", "zdfneo", "zdfinfo", "one",
    "ard-alpha", "tagesschau24", "phoenix", "dw", "br-nord", "br-sued", "hr", "mdr-sachsen",
    "mdr-sachsen-anhalt", "mdr-thueringen", "ndr-niedersachsen", "ndr-hamburg", "ndr-mv",
    "ndr-sh", "rbb-berlin", "rbb-brandenburg", "sr", "swr-bw", "swr-rp", "wdr", "wdr-aachen",
    "wdr-bergisches-land", "wdr-bonn", "wdr-dortmund", "wdr-duisburg", "wdr-duesseldorf",
    "wdr-muensterland", "wdr-owl", "wdr-ruhr", "wdr-suedwestfalen",
);

static RADIO_LOGOS: &[(&str, &[u8])] = logos!("radio":
    "maus", "bayern-1", "bayern-2", "bayern-3", "br-klassik", "deutschlandfunk",
    "deutschlandfunk-kultur", "deutschlandfunk-nova", "hr1", "hr2", "hr3", "hr4", "hr-info",
    "mdr-sachsen", "mdr-jump", "mdr-kultur", "ndr-1-niedersachsen", "ndr-2", "ndr-kultur",
    "n-joy", "swr1-bw", "swr-kultur", "swr3", "swr4-bw", "1live", "wdr-2", "wdr-3", "wdr-4",
    "wdr-5",
);

/// The logo (PNG) of a channel.
pub fn logo_png(kind: Kind, id: &str) -> Option<&'static [u8]> {
    let list = match kind {
        Kind::Tv => TV_LOGOS,
        Kind::Radio => RADIO_LOGOS,
    };
    list.iter().find(|(i, _)| *i == id).map(|(_, png)| *png)
}

/// A decoded logo (RGBA).
pub struct Logo {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub fn decode_logo(kind: Kind, id: &str) -> Option<Logo> {
    let png = logo_png(kind, id)?;
    match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            Some(Logo {
                width: rgba.width() as usize,
                height: rgba.height() as usize,
                rgba: rgba.into_raw(),
            })
        }
        Err(e) => {
            log::warn!("logo of {id}: {e}");
            None
        }
    }
}

/// `#RRGGBB` → RGB (gray if it isn't one).
pub fn plate_rgb(plate: &str) -> [u8; 3] {
    let hex = plate.strip_prefix('#').unwrap_or("");
    let channel = |i: usize| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
    };
    match (hex.len(), channel(0), channel(2), channel(4)) {
        (6, Some(r), Some(g), Some(b)) => [r, g, b],
        _ => [0x80, 0x80, 0x80],
    }
}

/// A Lua string literal (any text, safely quoted).
fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\{:03}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub const TV_SCRIPT_NAME: &str = "curator-tv.lua";

/// The mpv script for TV: `channels` to switch between, starting at `start` (0-based).
/// `failed` is shown under the channel's name when it can't be played (no internet, the
/// broadcaster changed its address, only within Germany, …).
pub fn tv_script(channels: &[&Channel], start: usize, failed: &str) -> String {
    let mut list = String::new();
    for c in channels {
        list.push_str(&format!(
            "  {{ name = {}, url = {} }},\n",
            lua_string(&c.name),
            lua_string(&c.url)
        ));
    }
    format!(
        r#"-- curator: TV channels (generated). Up / down, next / previous and channel up / down
-- switch channels, around the list.
local channels = {{
{list}}}
local current = {current}
local failed = {failed}

local function show(seconds)
    mp.osd_message(channels[current].name, seconds)
end

local function play(i)
    current = (i - 1) % #channels + 1
    mp.set_property("force-media-title", channels[current].name)
    mp.commandv("loadfile", channels[current].url, "replace")
    show(4)
end

local function bind(keys, step)
    for _, key in ipairs(keys) do
        mp.add_forced_key_binding(key, "curator-tv-" .. key, function() play(current + step) end)
    end
end
bind({{ "UP", "NEXT", "PGUP", "CHANNEL_UP" }}, 1)
bind({{ "DOWN", "PREV", "PGDWN", "CHANNEL_DOWN" }}, -1)
mp.register_script_message("curator-tv-step", function(step)
    play(current + (tonumber(step) or 0))
end)
mp.register_event("file-loaded", function() show(4) end)
mp.register_event("end-file", function(e)
    if e.reason == "error" or e.reason == "eof" then
        mp.osd_message(channels[current].name .. "\n" .. failed, 3600)
    end
end)
"#,
        current = start.min(channels.len().saturating_sub(1)) + 1,
        failed = lua_string(failed),
    )
}

/// Write the TV script into the player cache.
pub fn write_tv_script(dir: &Path, script: &str) -> std::io::Result<PathBuf> {
    let path = dir.join(TV_SCRIPT_NAME);
    std::fs::write(&path, script)?;
    Ok(path)
}

/// Follow mpv's `media-title` over its IPC socket (the TV channel shown, for the
/// statistics). The thread ends when mpv closes the socket.
pub fn watch_title(socket: PathBuf) -> Arc<Mutex<Option<String>>> {
    let title = Arc::new(Mutex::new(None));
    let shared = title.clone();
    let spawned = std::thread::Builder::new()
        .name("tv-title".into())
        .spawn(move || {
            if let Err(e) = follow_title(&socket, &shared) {
                log::debug!("TV title: {e}");
            }
        });
    if let Err(e) = spawned {
        log::warn!("TV title thread: {e}");
    }
    title
}

fn follow_title(socket: &Path, title: &Mutex<Option<String>>) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match UnixStream::connect(socket) {
            Ok(s) => break s,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e),
        }
    };
    let mut w = stream.try_clone()?;
    writeln!(
        w,
        "{}",
        serde_json::json!({ "command": ["observe_property", 1, "media-title"] })
    )?;
    for line in BufReader::new(stream).lines() {
        if let Some(new) = title_event(&line?) {
            *title.lock().unwrap_or_else(|p| p.into_inner()) = Some(new);
        }
    }
    Ok(())
}

/// The new title from an mpv event line, if it is one.
fn title_event(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    (v.get("event")?.as_str()? == "property-change" && v.get("name")?.as_str()? == "media-title")
        .then(|| v.get("data")?.as_str().map(str::to_string))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_valid() {
        for kind in [Kind::Tv, Kind::Radio] {
            let list = kind.channels();
            assert!(!list.is_empty());
            for (i, c) in list.iter().enumerate() {
                assert!(crate::config::is_valid_id(&c.id), "{}", c.id);
                assert!(list[..i].iter().all(|o| o.id != c.id), "{} twice", c.id);
                assert!(c.url.starts_with("https://"), "{}: {}", c.id, c.url);
                assert!(!c.url.contains(['"', '\\', '\n', ' ']), "{}", c.id);
                assert!(!c.name.is_empty() && !c.group.is_empty(), "{}", c.id);
                assert_ne!(plate_rgb(&c.plate), [0x80, 0x80, 0x80], "{}", c.id);
                assert!(
                    decode_logo(kind, &c.id).is_some_and(|l| l.width > 0 && l.height > 0),
                    "logo of {}",
                    c.id
                );
            }
        }
    }

    #[test]
    fn every_logo_belongs_to_a_channel() {
        for (kind, logos) in [(Kind::Tv, TV_LOGOS), (Kind::Radio, RADIO_LOGOS)] {
            assert_eq!(logos.len(), kind.channels().len());
            for (id, _) in logos {
                assert!(kind.channels().iter().any(|c| c.id == *id), "{id}");
            }
        }
        // And the folders hold no other files.
        for (dir, logos) in [("tv", TV_LOGOS), ("radio", RADIO_LOGOS)] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets/broadcast/logos")
                .join(dir);
            let files = std::fs::read_dir(path).unwrap().count();
            assert_eq!(files, logos.len(), "{dir}");
        }
    }

    #[test]
    fn selected_keeps_the_configured_order_and_skips_unknown_ids() {
        let ids = ["zdf", "gone-channel", "das-erste"].map(String::from);
        let picked: Vec<&str> = selected(Kind::Tv, &ids)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(picked, ["zdf", "das-erste"]);
        assert!(selected(Kind::Radio, &ids).is_empty());
    }

    #[test]
    fn plates() {
        assert_eq!(plate_rgb("#1D2433"), [0x1d, 0x24, 0x33]);
        assert_eq!(plate_rgb("1D2433"), [0x80, 0x80, 0x80]);
        assert_eq!(plate_rgb("#12345"), [0x80, 0x80, 0x80]);
        assert_eq!(plate_rgb("#ÄÖ1234"), [0x80, 0x80, 0x80]);
    }

    #[test]
    fn lua_strings_are_quoted() {
        assert_eq!(lua_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\010d\"");
        assert_eq!(lua_string("Süd"), "\"Süd\"");
    }

    #[test]
    fn tv_script_lists_the_channels_and_starts_at_the_chosen_one() {
        let list = selected(Kind::Tv, &["das-erste", "zdf"].map(String::from));
        let script = tv_script(&list, 1, "Not available \"now\"");
        assert!(script.contains("{ name = \"Das Erste\", url = \"https://"));
        assert!(script.contains("{ name = \"ZDF\", url = \"https://"));
        assert!(script.contains("local current = 2\n"));
        assert!(script.contains("local failed = \"Not available \\\"now\\\"\""));
        // Out of range: the last one.
        assert!(tv_script(&list, 9, "x").contains("local current = 2\n"));
    }

    #[test]
    fn tv_script_runs_in_mpv() {
        // The script must at least load: mpv prints Lua errors. Skipped without mpv.
        if std::process::Command::new("mpv")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("curator-tv-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = selected(Kind::Tv, &["das-erste", "zdf"].map(String::from));
        let script = write_tv_script(&dir, &tv_script(&list, 0, "x")).unwrap();
        let out = std::process::Command::new("mpv")
            .args([
                "--no-config",
                "--vo=null",
                "--ao=null",
                "--length=0.2",
                "--msg-level=all=warn",
            ])
            .arg(format!("--script={}", script.display()))
            .arg("av://lavfi:anullsrc")
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let log = String::from_utf8_lossy(&out.stderr).to_string()
            + &String::from_utf8_lossy(&out.stdout);
        assert!(!log.contains("lua"), "{log}");
        assert!(!log.to_lowercase().contains("error"), "{log}");
    }

    #[test]
    fn title_events() {
        assert_eq!(
            title_event(r#"{"event":"property-change","id":1,"name":"media-title","data":"ZDF"}"#),
            Some("ZDF".into())
        );
        assert_eq!(
            title_event(r#"{"event":"property-change","id":1,"name":"pause","data":true}"#),
            None
        );
        assert_eq!(title_event("garbage"), None);
    }
}
