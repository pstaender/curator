//! The audio and subtitle tracks of a video file, for its start options (long press).
//!
//! They are read with mpv itself, with the same language settings as for playing: so the
//! list also has subtitle files next to the video (mpv loads them), and the preselected
//! tracks are the ones mpv would choose by itself. Read-only: mpv opens the file paused
//! and quits as soon as it is loaded (`PROBE_SCRIPT`).

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::tr;

/// Written into our player cache; prints the track list as JSON and quits.
pub const PROBE_SCRIPT_NAME: &str = "curator-tracks.lua";
pub const PROBE_SCRIPT: &str = r#"-- curator: print the track list and quit (start options).
mp.register_event("file-loaded", function()
    local duration = mp.get_property_number("duration")
    if duration then
        io.write("CURATOR-DURATION " .. string.format("%.3f", duration) .. "\n")
    end
    local list = require("mp.utils").format_json(mp.get_property_native("track-list"))
    io.write("CURATOR-TRACKS " .. (list or "[]") .. "\n")
    io.flush()
    mp.command("quit")
end)
mp.register_event("end-file", function() mp.command("quit") end)
"#;
const MARKER: &str = "CURATOR-TRACKS ";
const DURATION_MARKER: &str = "CURATOR-DURATION ";

/// What the probe found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probe {
    pub tracks: Vec<Track>,
    /// Length in seconds, if mpv knows it.
    pub duration: Option<f64>,
}

/// The length from the probe's output (a positive, finite number only).
pub fn parse_duration(output: &str) -> Option<f64> {
    output
        .lines()
        .find_map(|l| l.strip_prefix(DURATION_MARKER))
        .and_then(|d| d.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
}
/// A file on a slow network share may take a moment; then the options go without tracks.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub kind: TrackKind,
    /// mpv's `--aid` / `--sid`.
    pub id: i64,
    pub lang: Option<String>,
    pub title: Option<String>,
    pub codec: Option<String>,
    pub channels: Option<i64>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub external: bool,
    /// mpv would play this one.
    pub selected: bool,
}

/// What to pass to mpv for a track type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Track(i64),
    Off,
}

impl Pick {
    pub fn arg(self) -> String {
        match self {
            Pick::Track(id) => id.to_string(),
            Pick::Off => "no".into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct RawTrack {
    #[serde(rename = "type")]
    kind: String,
    id: i64,
    lang: Option<String>,
    title: Option<String>,
    codec: Option<String>,
    audio_channels: Option<i64>,
    demux_channel_count: Option<i64>,
    #[serde(default)]
    forced: bool,
    #[serde(default)]
    hearing_impaired: bool,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    selected: bool,
}

/// The audio and subtitle tracks from the probe's output (video tracks are left out).
pub fn parse(output: &str) -> Result<Vec<Track>, String> {
    let json = output
        .lines()
        .find_map(|l| l.strip_prefix(MARKER))
        .ok_or("no track list")?;
    let raw: Vec<RawTrack> = serde_json::from_str(json.trim()).map_err(|e| e.to_string())?;
    Ok(raw
        .into_iter()
        .filter_map(|t| {
            let kind = match t.kind.as_str() {
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(Track {
                kind,
                id: t.id,
                lang: t.lang.filter(|l| !l.is_empty() && l != "und"),
                title: t.title.filter(|l| !l.is_empty()),
                codec: t.codec,
                channels: t.audio_channels.or(t.demux_channel_count),
                forced: t.forced,
                hearing_impaired: t.hearing_impaired,
                external: t.external,
                selected: t.selected,
            })
        })
        .collect())
}

/// Read the tracks and length of `file` (call it in a thread; it waits for mpv).
pub fn probe(
    file: &Path,
    audio_languages: &[String],
    subtitle_languages: &[String],
    cache_dir: &Path,
) -> Result<Probe, String> {
    let mut cmd = crate::player::probe_tracks_command(
        file,
        &cache_dir.join(PROBE_SCRIPT_NAME),
        audio_languages,
        subtitle_languages,
        cache_dir,
    );
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    // Read in a thread: a long list must not fill the pipe while we wait.
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(30));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("mpv took too long".into());
            }
        }
    }
    let output = reader.join().unwrap_or_default();
    Ok(Probe {
        tracks: parse(&output)?,
        duration: parse_duration(&output),
    })
}

/// Tracks of one kind.
pub fn of_kind(tracks: &[Track], kind: TrackKind) -> Vec<&Track> {
    tracks.iter().filter(|t| t.kind == kind).collect()
}

/// ISO 639 codes (639-1, 639-2/T, 639-2/B) and the language's name.
const LANGUAGES: &[(&[&str], &str)] = &[
    (&["de", "deu", "ger"], crate::tr_noop!("German")),
    (&["en", "eng"], crate::tr_noop!("English")),
    (&["fr", "fra", "fre"], crate::tr_noop!("French")),
    (&["es", "spa"], crate::tr_noop!("Spanish")),
    (&["it", "ita"], crate::tr_noop!("Italian")),
    (&["nl", "nld", "dut"], crate::tr_noop!("Dutch")),
    (&["pt", "por"], crate::tr_noop!("Portuguese")),
    (&["pl", "pol"], crate::tr_noop!("Polish")),
    (&["cs", "ces", "cze"], crate::tr_noop!("Czech")),
    (&["da", "dan"], crate::tr_noop!("Danish")),
    (&["sv", "swe"], crate::tr_noop!("Swedish")),
    (
        &["no", "nb", "nn", "nor", "nob", "nno"],
        crate::tr_noop!("Norwegian"),
    ),
    (&["fi", "fin"], crate::tr_noop!("Finnish")),
    (&["tr", "tur"], crate::tr_noop!("Turkish")),
    (&["ru", "rus"], crate::tr_noop!("Russian")),
    (&["el", "ell", "gre"], crate::tr_noop!("Greek")),
    (&["hu", "hun"], crate::tr_noop!("Hungarian")),
    (&["ar", "ara"], crate::tr_noop!("Arabic")),
    (&["hi", "hin"], crate::tr_noop!("Hindi")),
    (&["ja", "jpn"], crate::tr_noop!("Japanese")),
    (&["ko", "kor"], crate::tr_noop!("Korean")),
    (&["zh", "zho", "chi"], crate::tr_noop!("Chinese")),
    (&["th", "tha"], crate::tr_noop!("Thai")),
    (&["uk", "ukr"], crate::tr_noop!("Ukrainian")),
];

/// The language's name in the interface language, or the code itself if we don't know it.
pub fn language_name(code: &str) -> String {
    // "en-US", "pt_BR" → the language part.
    let base = code
        .split(['-', '_'])
        .next()
        .unwrap_or(code)
        .to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(codes, _)| codes.contains(&base.as_str()))
        .map_or_else(
            || code.to_string(),
            |(_, name)| crate::i18n::tr(name).into(),
        )
}

/// "German", "English – Commentary", "Track 3".
pub fn label(track: &Track) -> String {
    let lang = track.lang.as_deref().map(language_name);
    // An external file's title is its file name: shown in the hint instead.
    let title = track.title.as_deref().filter(|_| !track.external);
    match (lang, title) {
        (Some(lang), Some(title)) if !title.eq_ignore_ascii_case(&lang) => {
            format!("{lang} – {title}")
        }
        (Some(lang), _) => lang,
        (None, Some(title)) => title.to_string(),
        (None, None) => tr!("Track {n}", n = track.id),
    }
}

/// The second line: forced, for the hearing impaired, file, codec and channels.
pub fn hint(track: &Track) -> String {
    let mut parts: Vec<String> = Vec::new();
    if track.forced {
        parts.push(tr!("Only forced parts").into());
    }
    if track.hearing_impaired {
        parts.push(tr!("For the hearing impaired").into());
    }
    if track.external {
        parts.push(match &track.title {
            Some(name) => tr!("File {name}", name = name),
            None => tr!("Separate file").into(),
        });
    }
    if let Some(codec) = &track.codec {
        parts.push(codec_name(codec));
    }
    if track.kind == TrackKind::Audio
        && let Some(n) = track.channels
    {
        parts.push(match n {
            1 => tr!("Mono").into(),
            2 => tr!("Stereo").into(),
            6 => "5.1".into(),
            8 => "7.1".into(),
            n => tr!("{n} channels", n = n),
        });
    }
    parts.join(" · ")
}

fn codec_name(codec: &str) -> String {
    match codec {
        "ac3" => "Dolby Digital".into(),
        "eac3" => "Dolby Digital Plus".into(),
        "truehd" => "Dolby TrueHD".into(),
        "dts" => "DTS".into(),
        "aac" => "AAC".into(),
        "mp3" => "MP3".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "flac" => "FLAC".into(),
        "subrip" => "SRT".into(),
        "ass" | "ssa" => "ASS".into(),
        "hdmv_pgs_subtitle" => "PGS".into(),
        "dvd_subtitle" => "VobSub".into(),
        "webvtt" => "WebVTT".into(),
        other => other.to_ascii_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shortened output of the probe for a file with two audio tracks, an embedded and an
    // external subtitle (mpv 0.37).
    const OUTPUT: &str = r#"CURATOR-TRACKS [{"default":false,"id":1,"selected":true,"type":"video","codec":"h264"},{"default":true,"type":"audio","id":1,"audio-channels":6,"selected":false,"codec":"ac3","lang":"eng","forced":false,"external":false},{"type":"audio","title":"Kommentar","demux-channel-count":2,"selected":true,"id":2,"codec":"aac","lang":"deu","hearing-impaired":false},{"id":1,"selected":false,"type":"sub","external":false,"codec":"subrip","lang":"deu","forced":true},{"selected":true,"external":true,"title":"film.en.srt","type":"sub","id":2,"external-filename":"film.en.srt","codec":"subrip","lang":"en"}]
"#;

    #[test]
    fn parses_audio_and_subtitles() {
        let tracks = parse(OUTPUT).unwrap();
        assert_eq!(tracks.len(), 4);
        let audio = of_kind(&tracks, TrackKind::Audio);
        assert_eq!(audio.len(), 2);
        assert_eq!(audio[0].channels, Some(6));
        assert_eq!(audio[1].channels, Some(2));
        assert!(audio[1].selected && !audio[0].selected);
        let subs = of_kind(&tracks, TrackKind::Subtitle);
        assert!(subs[0].forced && !subs[0].external);
        assert!(subs[1].external && subs[1].selected);
    }

    #[test]
    fn duration() {
        assert_eq!(
            parse_duration("CURATOR-DURATION 5400.120\nCURATOR-TRACKS []"),
            Some(5400.12)
        );
        assert_eq!(parse_duration("CURATOR-TRACKS []"), None);
        assert_eq!(parse_duration("CURATOR-DURATION nan"), None);
        assert_eq!(parse_duration("CURATOR-DURATION 0"), None);
    }

    #[test]
    fn output_without_the_list_is_an_error() {
        assert!(parse("").is_err());
        assert!(parse("CURATOR-TRACKS {broken").is_err());
        assert_eq!(parse("noise\nCURATOR-TRACKS []\n").unwrap(), Vec::new());
    }

    #[test]
    fn labels() {
        crate::i18n::set(crate::i18n::Lang::En);
        let tracks = parse(OUTPUT).unwrap();
        assert_eq!(label(&tracks[0]), "English");
        assert_eq!(hint(&tracks[0]), "Dolby Digital · 5.1");
        assert_eq!(label(&tracks[1]), "German – Kommentar");
        assert_eq!(hint(&tracks[1]), "AAC · Stereo");
        assert_eq!(hint(&tracks[2]), "Only forced parts · SRT");
        // An external file: its name is in the hint, not the label.
        assert_eq!(label(&tracks[3]), "English");
        assert_eq!(hint(&tracks[3]), "File film.en.srt · SRT");
        let unknown = Track {
            lang: None,
            title: None,
            ..tracks[0].clone()
        };
        assert_eq!(label(&unknown), "Track 1");
        assert_eq!(language_name("pt-BR"), "Portuguese");
        assert_eq!(language_name("xyz"), "xyz");
    }

    #[test]
    fn pick_args() {
        assert_eq!(Pick::Track(3).arg(), "3");
        assert_eq!(Pick::Off.arg(), "no");
    }
}
