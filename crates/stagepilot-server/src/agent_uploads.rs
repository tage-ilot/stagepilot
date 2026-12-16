//! The staging area for files an AI sends to be put into ProPresenter through VerseVision (pictures, videos, notes).
//!
//! An AI may be on another computer, so it never names a path on this one: it sends the bytes here (one streamed
//! `PUT /api/v1/agent/uploads?name=...`, or `upload_media_chunk` pieces over MCP) and gets an `upload_id` back. The bytes live in
//! `<settings folder>/versevision/agent-uploads/`, in files named by a random id (never by anything the AI wrote), readable by this
//! user only. Nothing here opens, runs, serves back or shows a staged file: only VerseVision's own intake reads one, when a person's
//! approved import (`import_media_to_propresenter`) uses it. No tool can read a staged file back.
//!
//! What is accepted is judged by what the bytes ARE, never by the name: pictures (PNG, JPEG, GIF, BMP, TIFF), videos (MP4, M4V,
//! QuickTime MOV) and plain-text notes. Zip files, other archives, folders, Word and PDF files, web pages, and anything else are
//! refused with a plain reason, which removes zip-bomb and path-traversal surface altogether.

use crate::{
    agent_proposals::{off_answer, paused_answer},
    agent_routes::{Failure, UNAVAILABLE},
    validation::http_error,
    Runtime,
};
use axum::{
    extract::{Request, State as AxState},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use stagepilot_agent::{
    proposals::clean_text,
    registry::{Caller, ToolError, ToolSpec},
    tokens::{Scope, Token},
};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::spawn_blocking};

pub(crate) const PATH: &str = "/api/v1/agent/uploads";
pub(crate) const UPLOAD_CHUNK: &str = "upload_media_chunk";
pub(crate) const LIST_UPLOADS: &str = "list_uploads";
pub(crate) const DELETE_UPLOAD: &str = "delete_upload";
pub(crate) const NAMES: [&str; 3] = [UPLOAD_CHUNK, LIST_UPLOADS, DELETE_UPLOAD];

/// The caps (tighter than VerseVision's own: 512 MB a file, 1 GB and 400 files a drop).
pub(crate) const MAX_FILES: usize = 20;
pub(crate) const MAX_STAGED_BYTES: u64 = 250 * 1024 * 1024;
pub(crate) const REST_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub(crate) const CHUNK_FILE_BYTES: u64 = 25 * 1024 * 1024;
pub(crate) const CHUNK_BYTES: usize = 192 * 1024;
pub(crate) const NOTES_BYTES: u64 = 2 * 1024 * 1024;
/// The most chunks one file can have: the 25 MB cap in 192 KiB pieces.
pub(crate) const MAX_CHUNKS: u32 = 134;
pub(crate) const LIFETIME_SECS: i64 = 24 * 60 * 60;
/// A file sent in pieces that stops getting pieces is let go of after this.
const PARTIAL_IDLE_SECS: i64 = 30 * 60;
const NAME_CHARS: usize = 80;
/// What must stay free on the disk after a file is staged.
const DISK_HEADROOM: u64 = 512 * 1024 * 1024;
/// The body of an `upload_media_chunk` call: a chunk in base64 plus the JSON around it.
pub(crate) const CHUNK_BODY_BYTES: usize = 320 * 1024;
const STREAM_IDLE: Duration = Duration::from_secs(20);
const STREAM_TOTAL: Duration = Duration::from_secs(15 * 60);
const WRITE_BATCH: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Picture,
    Video,
    Notes,
}

impl Kind {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Kind::Picture => "picture",
            Kind::Video => "video",
            Kind::Notes => "notes",
        }
    }

    fn parse(text: &str) -> Option<Kind> {
        match text {
            "picture" => Some(Kind::Picture),
            "video" => Some(Kind::Video),
            "notes" => Some(Kind::Notes),
            _ => None,
        }
    }
}

/// A file that is staged and judged.
#[derive(Clone, Debug)]
pub(crate) struct Staged {
    pub(crate) id: String,
    pub(crate) token: i64,
    /// A plain file name (sanitised), with the extension its content says.
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    pub(crate) expires: i64,
}

struct Partial {
    id: String,
    token: i64,
    name: String,
    /// Chunks the sender said it will send (0 for a streamed upload).
    total: u32,
    next: u32,
    bytes: u64,
    cap: u64,
    hasher: Sha256,
    touched: i64,
}

#[derive(Default)]
struct State {
    ready: Vec<Staged>,
    partial: Vec<Partial>,
    scanned: bool,
}

type Free = Arc<dyn Fn() -> u64 + Send + Sync>;
type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Default)]
struct Hooks {
    free: Option<Free>,
    clock: Option<Clock>,
    limits: Option<Limits>,
}

/// The caps in force (the constants, unless a test lowers them).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_files: usize,
    pub max_total: u64,
    pub rest_file: u64,
    pub chunk_file: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: MAX_FILES,
            max_total: MAX_STAGED_BYTES,
            rest_file: REST_FILE_BYTES,
            chunk_file: CHUNK_FILE_BYTES,
        }
    }
}

pub struct AgentUploads {
    state: Mutex<State>,
    hooks: Mutex<Hooks>,
    streams: Semaphore,
}

impl Default for AgentUploads {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            hooks: Mutex::default(),
            streams: Semaphore::new(2),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// "12.5 MB" for a person.
pub(crate) fn size_words(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{bytes} bytes")
    }
}

// ---- names ------------------------------------------------------------------------------------------------

const CLUTTER: [&str; 6] = [
    ".ds_store",
    "__macosx",
    "thumbs.db",
    "desktop.ini",
    ".localized",
    "icon\r",
];

/// A plain file name from whatever the AI sent: the last part of any path, no control characters, no characters a file system
/// treats specially, no leading dots, at most 80 characters (the end with the extension is kept). `Err` says why not.
pub(crate) fn plain_name(raw: &str) -> Result<String, String> {
    if raw.ends_with('/') || raw.ends_with('\\') {
        return Err(
            "That is a folder, not a file. Send one picture, one video or one notes file at a time."
                .into(),
        );
    }
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    if CLUTTER.contains(&last.to_lowercase().as_str()) {
        return Err("That is computer clutter, not a picture, a video or notes.".into());
    }
    let cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{200b}\u{200c}\u{200d}\u{200e}\u{200f}\u{feff}".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' '])
        .to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| matches!(c, '.' | '_' | ' ')) {
        return Err("Give the file a plain name like \"photo.jpg\".".into());
    }
    let (stem, ext) = match cleaned.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= 8 => {
            (stem.to_string(), format!(".{ext}"))
        }
        _ => (cleaned.clone(), String::new()),
    };
    let room = NAME_CHARS.saturating_sub(ext.chars().count()).max(1);
    let stem: String = stem.chars().take(room).collect();
    Ok(format!("{}{ext}", stem.trim_end()))
}

/// The name with the extension its content says (`photo.png` that holds a JPEG becomes `photo.jpg`).
fn named_for(name: &str, ext: &str) -> String {
    let stem = match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() && e.chars().count() <= 8 => stem,
        _ => name,
    };
    let room = NAME_CHARS.saturating_sub(ext.len() + 1).max(1);
    let stem: String = stem.chars().take(room).collect();
    format!("{}.{ext}", stem.trim_end())
}

// ---- judging what the bytes are --------------------------------------------------------------------------------

enum Sniffed {
    Picture(&'static str),
    Video(&'static str),
    Text,
    Refused(&'static str),
}

fn sniff(head: &[u8]) -> Sniffed {
    let starts = |magic: &[u8]| head.starts_with(magic);
    if starts(b"\x89PNG\r\n\x1a\n") {
        return Sniffed::Picture("png");
    }
    if starts(&[0xff, 0xd8, 0xff]) {
        return Sniffed::Picture("jpg");
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return Sniffed::Picture("gif");
    }
    if starts(b"II*\0") || starts(b"MM\0*") {
        return Sniffed::Picture("tiff");
    }
    if starts(b"BM") && head.len() >= 18 {
        let dib = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
        if matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124) {
            return Sniffed::Picture("bmp");
        }
    }
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") || starts(b"PK\x07\x08") {
        return Sniffed::Refused(
            "Zip files (and Word files, which are zip files inside) are not accepted. Send each picture or video as its own file, and notes as plain text.",
        );
    }
    if starts(&[0x1f, 0x8b])
        || starts(b"7z\xbc\xaf\x27\x1c")
        || starts(b"Rar!")
        || starts(b"BZh")
        || starts(&[0xfd, b'7', b'z', b'X', b'Z', 0])
        || (head.len() > 262 && &head[257..262] == b"ustar")
    {
        return Sniffed::Refused(
            "Archives are not accepted. Send each picture or video as its own file.",
        );
    }
    if starts(b"%PDF-") {
        return Sniffed::Refused(
            "PDF files are not accepted. Send the notes as plain text, or use import_sermon_points_to_propresenter.",
        );
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Sniffed::Refused(
            "WebP pictures are not accepted. Save the picture as PNG or JPEG first.",
        );
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return match &head[8..12] {
            b"qt  " => Sniffed::Video("mov"),
            b"M4V " | b"M4VH" | b"M4VP" => Sniffed::Video("m4v"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"avif" | b"avis" => {
                Sniffed::Refused(
                    "HEIC and AVIF pictures are not accepted. Save the picture as PNG or JPEG first.",
                )
            }
            b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42"
            | b"avc1" | b"dash" | b"3gp4" | b"3gp5" | b"3gp6" | b"3g2a" => Sniffed::Video("mp4"),
            _ => Sniffed::Refused("That is not a video format VerseVision can use (MP4, M4V or MOV)."),
        };
    }
    // An older QuickTime movie starts with an atom, not with `ftyp`.
    if head.len() >= 12 && matches!(&head[4..8], b"moov" | b"mdat" | b"wide" | b"free" | b"skip") {
        return Sniffed::Video("mov");
    }
    Sniffed::Text
}

/// Judge the staged bytes by their content. `Ok((kind, extension))` or a plain reason.
fn judge(path: &Path, size: u64) -> Result<(Kind, &'static str), String> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(4 * 1024 * 1024).read_to_end(&mut head))
        .map_err(|_| "The file could not be read back.".to_string())?;
    match sniff(&head) {
        Sniffed::Picture(ext) => {
            if versevision_pp::graphics::image_size(&head).is_none() {
                return Err(
                    "That is not a picture VerseVision can read (a PNG, JPEG, GIF, BMP or TIFF file).".into(),
                );
            }
            Ok((Kind::Picture, ext))
        }
        Sniffed::Video(ext) => Ok((Kind::Video, ext)),
        Sniffed::Refused(why) => Err(why.into()),
        Sniffed::Text => {
            if size > NOTES_BYTES {
                return Err(format!(
                    "That is not a picture or a video, and notes are at most {} as plain text.",
                    size_words(NOTES_BYTES)
                ));
            }
            let text = std::str::from_utf8(&head).map_err(|_| {
                "That is not a picture, a video or plain-text notes. Pictures (PNG, JPEG, GIF, BMP, TIFF) and videos (MP4, M4V, MOV) are accepted, and notes as plain text.".to_string()
            })?;
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err("That is not a picture, a video or plain-text notes.".into());
            }
            let front: String = text.chars().take(2048).collect::<String>().to_lowercase();
            if [
                "<!doctype",
                "<html",
                "<script",
                "<body",
                "<?xml",
                "<svg",
                "<iframe",
            ]
            .iter()
            .any(|marker| front.contains(marker))
            {
                return Err(
                    "That is a web page or markup, not notes. Send the notes as plain text.".into(),
                );
            }
            if text.trim().is_empty() {
                return Err("That file is empty.".into());
            }
            Ok((Kind::Notes, "txt"))
        }
    }
}

// ---- the store -----------------------------------------------------------------------------------------------

fn ready_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.bin"))
}
fn part_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.part"))
}
fn meta_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn remove(root: &Path, id: &str) {
    for path in [
        ready_path(root, id),
        part_path(root, id),
        meta_path(root, id),
    ] {
        let _ = std::fs::remove_file(path);
    }
}

fn write_meta(root: &Path, s: &Staged) -> std::io::Result<()> {
    let text = json!({
        "id": s.id, "token": s.token, "name": s.name, "kind": s.kind.word(),
        "bytes": s.bytes, "sha256": s.sha256, "expires": s.expires,
    });
    let mut file = create_private(&meta_path(root, &s.id))?;
    file.write_all(text.to_string().as_bytes())
}

impl AgentUploads {
    pub(crate) fn now(&self) -> i64 {
        match &lock(&self.hooks).clock {
            Some(clock) => clock(),
            None => chrono::Utc::now().timestamp(),
        }
    }

    fn free(&self, root: &Path) -> u64 {
        let hook = lock(&self.hooks).free.clone();
        match hook {
            Some(free) => free(),
            // If the disk cannot be asked, nothing is accepted: fail closed.
            None => fs4::available_space(root).unwrap_or(0),
        }
    }

    /// The disk space reported (tests).
    #[doc(hidden)]
    pub fn set_free_space_for_test(&self, free: Option<Free>) {
        lock(&self.hooks).free = free;
    }

    /// Lower caps, so a test does not have to move hundreds of megabytes (tests).
    #[doc(hidden)]
    pub fn set_limits_for_test(&self, limits: Option<Limits>) {
        lock(&self.hooks).limits = limits;
    }

    fn limits(&self) -> Limits {
        lock(&self.hooks).limits.unwrap_or_default()
    }

    /// The clock the 24 hours run on (tests).
    #[doc(hidden)]
    pub fn set_clock_for_test(&self, clock: Option<Clock>) {
        lock(&self.hooks).clock = clock;
    }

    /// Reads what an earlier run left (once), and lets go of what has expired or was never finished.
    fn sweep(&self, root: &Path) {
        let now = self.now();
        let mut state = lock(&self.state);
        if !state.scanned {
            state.scanned = true;
            state.ready.clear();
            state.partial.clear();
            let mut keep: Vec<Staged> = Vec::new();
            for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".json").filter(|id| id_ok(id)) else {
                    continue;
                };
                let meta = std::fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok());
                let size = std::fs::metadata(ready_path(root, id)).map(|m| m.len());
                if let (Some(m), Ok(size)) = (meta, size) {
                    if let (Some(kind), Some(name), Some(sha), Some(token), Some(expires)) = (
                        m["kind"].as_str().and_then(Kind::parse),
                        m["name"].as_str(),
                        m["sha256"].as_str(),
                        m["token"].as_i64(),
                        m["expires"].as_i64(),
                    ) {
                        if m["bytes"].as_u64() == Some(size) {
                            keep.push(Staged {
                                id: id.to_string(),
                                token,
                                name: name.to_string(),
                                kind,
                                bytes: size,
                                sha256: sha.to_string(),
                                expires,
                            });
                        }
                    }
                }
            }
            // Anything on disk that is not a complete, recorded file (a piece left by a crash, a stray file) goes.
            let known: std::collections::BTreeSet<String> =
                keep.iter().map(|s| s.id.clone()).collect();
            for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let id = name.split('.').next().unwrap_or("");
                if !known.contains(id) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            state.ready = keep;
        }
        let expired: Vec<String> = state
            .ready
            .iter()
            .filter(|s| s.expires <= now)
            .map(|s| s.id.clone())
            .collect();
        for id in &expired {
            remove(root, id);
        }
        state.ready.retain(|s| s.expires > now);
        let idle: Vec<String> = state
            .partial
            .iter()
            .filter(|p| p.touched + PARTIAL_IDLE_SECS <= now)
            .map(|p| p.id.clone())
            .collect();
        for id in &idle {
            remove(root, id);
        }
        state
            .partial
            .retain(|p| p.touched + PARTIAL_IDLE_SECS > now);
    }

    pub(crate) fn sweep_now(&self, root: &Path) {
        if root.is_dir() {
            self.sweep(root);
        }
    }

    fn prepare_root(&self, root: &Path) -> Result<(), String> {
        crate::versevision_addon::create_private_dir(root)
            .map_err(|_| "StagePilot could not make its folder for uploads.".to_string())?;
        self.sweep(root);
        Ok(())
    }

    /// Takes one place for a file about to be sent. `cap`: the most bytes this file may have; `declared`: what the sender says.
    fn begin(
        &self,
        root: &Path,
        token: i64,
        name: &str,
        total: u32,
        cap: u64,
        declared: Option<u64>,
    ) -> Result<String, String> {
        self.prepare_root(root)?;
        let limits = self.limits();
        let id = new_id();
        {
            let state = lock(&self.state);
            if state.ready.len() + state.partial.len() >= limits.max_files {
                return Err(format!(
                    "StagePilot already holds {} uploaded files. Delete one you no longer need (delete_upload), or wait until an import has used them.",
                    limits.max_files
                ));
            }
            let held: u64 = state.ready.iter().map(|s| s.bytes).sum::<u64>()
                + state.partial.iter().map(|p| p.bytes).sum::<u64>();
            if held + declared.unwrap_or(0) > limits.max_total {
                return Err(format!(
                    "That would hold more than {} of uploads at once. Delete some first (delete_upload).",
                    size_words(limits.max_total)
                ));
            }
        }
        let need = declared.unwrap_or(cap).min(cap);
        if self.free(root) < need.saturating_add(DISK_HEADROOM) {
            return Err(
                "There is not enough free space on this computer's disk to take that file.".into(),
            );
        }
        create_private(&part_path(root, &id))
            .map_err(|_| "StagePilot could not start storing the file.".to_string())?;
        lock(&self.state).partial.push(Partial {
            id: id.clone(),
            token,
            name: name.to_string(),
            total,
            next: 0,
            bytes: 0,
            cap,
            hasher: Sha256::new(),
            touched: self.now(),
        });
        Ok(id)
    }

    /// Adds bytes to a file being sent. A refusal leaves the file as it was; `abort` ends it.
    fn append(&self, root: &Path, id: &str, data: &[u8]) -> Result<(), String> {
        let max_total = self.limits().max_total;
        {
            let mut state = lock(&self.state);
            let held: u64 = state.ready.iter().map(|s| s.bytes).sum::<u64>()
                + state.partial.iter().map(|p| p.bytes).sum::<u64>();
            let Some(p) = state.partial.iter_mut().find(|p| p.id == id) else {
                return Err("That upload is no longer there.".into());
            };
            if p.bytes + data.len() as u64 > p.cap {
                return Err(format!(
                    "That file is bigger than the {} limit.",
                    size_words(p.cap)
                ));
            }
            if held + data.len() as u64 > max_total {
                return Err(format!(
                    "That would hold more than {} of uploads at once. Delete some first (delete_upload).",
                    size_words(max_total)
                ));
            }
            p.bytes += data.len() as u64;
            p.hasher.update(data);
            p.touched = self.now();
        }
        let wrote = std::fs::OpenOptions::new()
            .append(true)
            .open(part_path(root, id))
            .and_then(|mut f| f.write_all(data));
        if wrote.is_err() {
            return Err(
                "The disk is full or cannot be written, so the file was not stored.".into(),
            );
        }
        Ok(())
    }

    fn abort(&self, root: &Path, id: &str) {
        lock(&self.state).partial.retain(|p| p.id != id);
        remove(root, id);
    }

    /// The file is complete: judge it by its content and keep it, or refuse it and remove it.
    fn finish(&self, root: &Path, id: &str) -> Result<Staged, String> {
        let (token, name, bytes, hasher) = {
            let state = lock(&self.state);
            let Some(p) = state.partial.iter().find(|p| p.id == id) else {
                return Err("That upload is no longer there.".into());
            };
            (p.token, p.name.clone(), p.bytes, p.hasher.clone())
        };
        let result = (|| {
            if bytes == 0 {
                return Err("That file is empty.".to_string());
            }
            let on_disk = std::fs::metadata(part_path(root, id))
                .map(|m| m.len())
                .unwrap_or(0);
            if on_disk != bytes {
                return Err("The file was not stored completely, so it was dropped.".to_string());
            }
            let (kind, ext) = judge(&part_path(root, id), bytes)?;
            let name = named_for(&name, ext);
            std::fs::rename(part_path(root, id), ready_path(root, id))
                .map_err(|_| "StagePilot could not keep the file.".to_string())?;
            let staged = Staged {
                id: id.to_string(),
                token,
                name,
                kind,
                bytes,
                sha256: hex::encode(hasher.finalize()),
                expires: self.now() + LIFETIME_SECS,
            };
            if write_meta(root, &staged).is_err() {
                remove(root, id);
                return Err("StagePilot could not keep the file.".to_string());
            }
            Ok(staged)
        })();
        let mut state = lock(&self.state);
        state.partial.retain(|p| p.id != id);
        match result {
            Ok(staged) => {
                state.ready.push(staged.clone());
                Ok(staged)
            }
            Err(why) => {
                drop(state);
                remove(root, id);
                Err(why)
            }
        }
    }

    /// What this token has staged, newest last.
    pub(crate) fn list(&self, root: &Path, token: i64) -> Vec<Staged> {
        self.sweep_now(root);
        lock(&self.state)
            .ready
            .iter()
            .filter(|s| s.token == token)
            .cloned()
            .collect()
    }

    /// The staged file with this id; `token`: only if that access sent it (`None`: whoever sent it).
    pub(crate) fn find(&self, root: &Path, token: Option<i64>, id: &str) -> Option<Staged> {
        self.sweep_now(root);
        lock(&self.state)
            .ready
            .iter()
            .find(|s| s.id == id && token.is_none_or(|t| s.token == t))
            .cloned()
    }

    /// The staged file's bytes, only if they are still exactly the ones that were judged (same size and SHA-256).
    pub(crate) fn read_verified(
        &self,
        root: &Path,
        token: Option<i64>,
        id: &str,
    ) -> Result<(Staged, Vec<u8>), Gone> {
        let staged = self.find(root, token, id).ok_or(Gone::Missing)?;
        let bytes = std::fs::read(ready_path(root, id)).map_err(|_| Gone::Missing)?;
        if bytes.len() as u64 != staged.bytes
            || hex::encode(Sha256::digest(&bytes)) != staged.sha256
        {
            return Err(Gone::Changed);
        }
        Ok((staged, bytes))
    }

    pub(crate) fn delete(&self, root: &Path, token: i64, id: &str) -> bool {
        self.sweep_now(root);
        let mut state = lock(&self.state);
        let had = state.ready.iter().any(|s| s.id == id && s.token == token);
        state.ready.retain(|s| !(s.id == id && s.token == token));
        drop(state);
        if had {
            remove(root, id);
        }
        had
    }

    /// Lets go of these files (an import that used them ended).
    pub(crate) fn delete_ids(&self, root: &Path, ids: &[String]) {
        let mut state = lock(&self.state);
        state.ready.retain(|s| !ids.contains(&s.id));
        drop(state);
        for id in ids {
            if id_ok(id) {
                remove(root, id);
            }
        }
    }

    /// Everything this token staged, including what it was still sending (Revoke).
    pub(crate) fn purge_token(&self, root: &Path, token: i64) {
        let mut gone: Vec<String> = Vec::new();
        {
            let mut state = lock(&self.state);
            gone.extend(
                state
                    .ready
                    .iter()
                    .filter(|s| s.token == token)
                    .map(|s| s.id.clone()),
            );
            gone.extend(
                state
                    .partial
                    .iter()
                    .filter(|p| p.token == token)
                    .map(|p| p.id.clone()),
            );
            state.ready.retain(|s| s.token != token);
            state.partial.retain(|p| p.token != token);
        }
        for id in gone {
            remove(root, &id);
        }
    }

    /// Everything, for everyone (Revoke MCP Access, or Allow MCP actions switched off).
    pub(crate) fn purge_all(&self, root: &Path) {
        let mut state = lock(&self.state);
        state.ready.clear();
        state.partial.clear();
        drop(state);
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }

    /// Waits until everything is gone, so an answer that says "revoked" or "off" is true when it is given.
    pub(crate) async fn purge_all_async(rt: &Arc<Runtime>) {
        let rt = rt.clone();
        let Ok(root) = upload_root(&rt) else { return };
        let _ = spawn_blocking(move || rt.agent_uploads.purge_all(&root)).await;
    }

    pub(crate) async fn purge_token_async(rt: &Arc<Runtime>, token: i64) {
        let rt = rt.clone();
        let Ok(root) = upload_root(&rt) else { return };
        let _ = spawn_blocking(move || rt.agent_uploads.purge_token(&root, token)).await;
    }

    /// Run by the maintenance timer.
    pub(crate) async fn sweep_async(rt: &Arc<Runtime>) {
        let rt = rt.clone();
        let Ok(root) = upload_root(&rt) else { return };
        let _ = spawn_blocking(move || rt.agent_uploads.sweep_now(&root)).await;
    }
}

pub(crate) enum Gone {
    Missing,
    Changed,
}

/// `<settings folder>/versevision/agent-uploads/` (a scratch folder while the settings are in memory).
pub(crate) fn upload_root(rt: &Runtime) -> std::io::Result<PathBuf> {
    Ok(rt.versevision_agent.root(rt)?.join("agent-uploads"))
}

// ---- the REST upload ------------------------------------------------------------------------------------------

fn plain_reply(status: u16, words: &str) -> Response {
    http_error(status, &clean_text(words, 300, false)).into_response()
}

fn mcp_actions_state(rt: &Arc<Runtime>) -> Result<Option<Value>, Failure> {
    let store = rt.agent.store()?;
    if !store.mcp_actions().map_err(|_| UNAVAILABLE)? {
        return Ok(Some(off_answer()));
    }
    if store.paused().map_err(|_| UNAVAILABLE)? {
        return Ok(Some(paused_answer()));
    }
    Ok(None)
}

fn view(s: &Staged, now: i64) -> Value {
    json!({
        "upload_id": s.id, "name": s.name, "kind": s.kind.word(), "bytes": s.bytes,
        "size": size_words(s.bytes), "sha256": s.sha256,
        "expires_in_minutes": ((s.expires - now).max(0) + 59) / 60,
    })
}

/// `PUT /api/v1/agent/uploads?name=<file name>`: one file, streamed.
pub(crate) async fn put_upload(
    AxState(rt): AxState<Arc<Runtime>>,
    Extension(token): Extension<Arc<Token>>,
    request: Request,
) -> Response {
    if request.method() != axum::http::Method::PUT {
        return plain_reply(405, "Use PUT.");
    }
    if token.scope != Scope::Propose {
        return plain_reply(403, "This access is read-only; it cannot upload.");
    }
    // Off (or paused): answered in plain words before the body is looked at; nothing is written.
    match mcp_actions_state(&rt) {
        Ok(Some(answer)) => return Json(answer).into_response(),
        Ok(None) => {}
        Err(error) => return error.into_response(),
    }
    let name = request.uri().query().and_then(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.into_owned())
    });
    let Some(raw) = name else {
        return plain_reply(
            400,
            "Say the file name: PUT /api/v1/agent/uploads?name=photo.jpg",
        );
    };
    let name = match plain_name(&raw) {
        Ok(name) => name,
        Err(why) => return plain_reply(422, &why),
    };
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let rest_cap = rt.agent_uploads.limits().rest_file;
    if declared.is_some_and(|n| n > rest_cap) {
        return plain_reply(
            413,
            &format!(
                "That file is bigger than the {} limit for one upload.",
                size_words(rest_cap)
            ),
        );
    }
    let Ok(_slot) = rt.agent_uploads.streams.try_acquire() else {
        return plain_reply(
            429,
            "Two uploads are already being received. Wait for one to finish.",
        );
    };
    let Ok(root) = upload_root(&rt) else {
        return UNAVAILABLE.into_response();
    };
    let id = {
        let rt2 = rt.clone();
        let (root, name) = (root.clone(), name.clone());
        let started = spawn_blocking(move || {
            rt2.agent_uploads
                .begin(&root, token.id, &name, 0, rest_cap, declared)
        })
        .await;
        match started {
            Ok(Ok(id)) => id,
            Ok(Err(why)) => return plain_reply(422, &why),
            Err(_) => return UNAVAILABLE.into_response(),
        }
    };
    let fail = |why: String, status: u16| {
        let (rt, root, id) = (rt.clone(), root.clone(), id.clone());
        async move {
            let _ = spawn_blocking(move || rt.agent_uploads.abort(&root, &id)).await;
            plain_reply(status, &why)
        }
    };
    let deadline = Instant::now() + STREAM_TOTAL;
    let mut stream = request.into_body().into_data_stream();
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let next = tokio::time::timeout(
            STREAM_IDLE.min(deadline.saturating_duration_since(Instant::now())),
            stream.next(),
        )
        .await;
        let done = match next {
            Err(_) => {
                return fail(
                    "The upload stopped arriving, so it was dropped.".into(),
                    408,
                )
                .await
            }
            Ok(None) => true,
            Ok(Some(Err(_))) => {
                return fail(
                    "The upload could not be read, so it was dropped.".into(),
                    400,
                )
                .await
            }
            Ok(Some(Ok(bytes))) => {
                buffer.extend_from_slice(&bytes);
                false
            }
        };
        if done || buffer.len() >= WRITE_BATCH {
            let chunk = std::mem::take(&mut buffer);
            if !chunk.is_empty() {
                let (rt2, root2, id2) = (rt.clone(), root.clone(), id.clone());
                let wrote =
                    spawn_blocking(move || rt2.agent_uploads.append(&root2, &id2, &chunk)).await;
                match wrote {
                    Ok(Ok(())) => {}
                    Ok(Err(why)) => return fail(why, 413).await,
                    Err(_) => return fail("The upload failed.".into(), 500).await,
                }
            }
        }
        if done {
            break;
        }
    }
    let (rt2, root2, id2) = (rt.clone(), root.clone(), id.clone());
    match spawn_blocking(move || rt2.agent_uploads.finish(&root2, &id2)).await {
        Ok(Ok(staged)) => {
            let mut response = Json(view(&staged, rt.agent_uploads.now())).into_response();
            *response.status_mut() = StatusCode::CREATED;
            response
        }
        Ok(Err(why)) => plain_reply(422, &why),
        Err(_) => UNAVAILABLE.into_response(),
    }
}

// ---- the three tools -----------------------------------------------------------------------------------------

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec::setup(
            UPLOAD_CHUNK,
            "Upload a picture, video or notes file (in pieces)",
            "Send ONE picture (PNG, JPEG, GIF, BMP, TIFF), video (MP4, M4V, MOV) or plain-text notes file to StagePilot, in pieces over MCP, so it can be put into ProPresenter with import_media_to_propresenter. Each piece is at most 196608 bytes (192 KiB) before base64; send piece 0 without upload_id, then the pieces 1.. in order with the upload_id you were given, the same name and the same total. The file is at most 25 MB, StagePilot holds at most 20 files and 250 MB, and keeps them 24 hours. Zip files, folders, PDF and Word files are refused; a file is judged by what it is, not by its name. Only works while the user has switched on 'Allow MCP actions'. A file you upload cannot be read back. Every piece counts as one call against your rate limit.",
            json!({
                "type": "object", "additionalProperties": false,
                "required": ["name", "index", "total", "data_base64"],
                "properties": {
                    "upload_id": {"type": "string", "pattern": "^[0-9a-f]{32}$",
                        "description": "Leave out for piece 0; the answer gives it."},
                    "name": {"type": "string", "maxLength": 200, "description": "A plain file name like photo.jpg."},
                    "index": {"type": "integer", "minimum": 0, "maximum": MAX_CHUNKS - 1},
                    "total": {"type": "integer", "minimum": 1, "maximum": MAX_CHUNKS},
                    "data_base64": {"type": "string", "maxLength": CHUNK_BYTES.div_ceil(3) * 4 + 4,
                        "description": "At most 196608 bytes before encoding."}
                }
            }),
            |ctx, caller, args| ctx.act(caller, UPLOAD_CHUNK, args),
        ),
        ToolSpec::setup(
            LIST_UPLOADS,
            "List the files you uploaded",
            "List the pictures, videos and notes files you uploaded and that are waiting to be imported: upload_id, name, kind, size, and how long StagePilot keeps them. The files themselves cannot be read back.",
            json!({"type": "object", "additionalProperties": false, "properties": {}}),
            |ctx, caller, args| ctx.act(caller, LIST_UPLOADS, args),
        ),
        ToolSpec::setup(
            DELETE_UPLOAD,
            "Delete an uploaded file",
            "Delete one file you uploaded (by upload_id) from StagePilot's staging area.",
            json!({"type": "object", "additionalProperties": false, "required": ["upload_id"],
                "properties": {"upload_id": {"type": "string", "pattern": "^[0-9a-f]{32}$"}}}),
            |ctx, caller, args| ctx.act(caller, DELETE_UPLOAD, args),
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChunkArgs {
    upload_id: Option<String>,
    name: String,
    index: u32,
    total: u32,
    data_base64: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    upload_id: String,
}

fn refuse<T>(why: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Rejected(clean_text(&why.into(), 300, false)))
}

pub(crate) async fn act(
    rt: &Arc<Runtime>,
    caller: &Caller,
    name: &'static str,
    args: Map<String, Value>,
) -> Result<Value, ToolError> {
    if caller.scope != Scope::Propose {
        return Err(ToolError::Forbidden);
    }
    let root = upload_root(rt).map_err(|_| ToolError::Unavailable)?;
    let token = caller.token_id;
    match name {
        UPLOAD_CHUNK => {
            let a: ChunkArgs = serde_json::from_value(Value::Object(args))
                .map_err(|_| ToolError::InvalidArguments)?;
            // Off (or paused): a plain answer, nothing stored, nothing decoded.
            match mcp_actions_state(rt) {
                Ok(Some(answer)) => return Ok(answer),
                Ok(None) => {}
                Err(_) => return Err(ToolError::Unavailable),
            }
            chunk(rt, &root, token, a).await
        }
        LIST_UPLOADS => {
            if !args.is_empty() {
                return Err(ToolError::InvalidArguments);
            }
            let rt2 = rt.clone();
            let rows = spawn_blocking(move || rt2.agent_uploads.list(&root, token))
                .await
                .map_err(|_| ToolError::Unavailable)?;
            let now = rt.agent_uploads.now();
            Ok(json!({
                "uploads": rows.iter().map(|s| view(s, now)).collect::<Vec<_>>(),
                "limits": limits(),
            }))
        }
        DELETE_UPLOAD => {
            let a: IdArgs = serde_json::from_value(Value::Object(args))
                .map_err(|_| ToolError::InvalidArguments)?;
            if !id_ok(&a.upload_id) {
                return refuse("That is not an upload id.");
            }
            let rt2 = rt.clone();
            let id = a.upload_id.clone();
            let had = spawn_blocking(move || rt2.agent_uploads.delete(&root, token, &id))
                .await
                .map_err(|_| ToolError::Unavailable)?;
            if had {
                Ok(json!({"deleted": true, "upload_id": a.upload_id}))
            } else {
                refuse("You have no upload with that id.")
            }
        }
        _ => Err(ToolError::NotFound),
    }
}

/// The caps, in words and numbers, for the answers and the status tool.
pub(crate) fn limits() -> Value {
    json!({
        "accepted": ["picture: PNG, JPEG, GIF, BMP, TIFF", "video: MP4, M4V, MOV", "notes: plain text"],
        "refused": ["zip and other archives", "folders", "PDF and Word files", "web pages", "anything else"],
        "max_files_staged": MAX_FILES,
        "max_total_mb": MAX_STAGED_BYTES / (1024 * 1024),
        "max_file_mb_rest": REST_FILE_BYTES / (1024 * 1024),
        "max_file_mb_mcp_chunks": CHUNK_FILE_BYTES / (1024 * 1024),
        "max_notes_mb": NOTES_BYTES / (1024 * 1024),
        "chunk_bytes_before_base64": CHUNK_BYTES,
        "kept_hours": LIFETIME_SECS / 3600,
    })
}

async fn chunk(
    rt: &Arc<Runtime>,
    root: &Path,
    token: i64,
    a: ChunkArgs,
) -> Result<Value, ToolError> {
    use base64::Engine;
    if a.total == 0 || a.total > MAX_CHUNKS || a.index >= a.total {
        return refuse(format!(
            "index must be below total, and total at most {MAX_CHUNKS} (a file is at most {} in pieces of 192 KiB).",
            size_words(CHUNK_FILE_BYTES)
        ));
    }
    if a.data_base64.len() > CHUNK_BYTES.div_ceil(3) * 4 + 4 {
        return refuse("That piece is bigger than 192 KiB. Send smaller pieces.");
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(a.data_base64.trim())
        .map_err(|_| ToolError::Rejected("data_base64 is not valid base64.".into()))?;
    if data.is_empty() || data.len() > CHUNK_BYTES {
        return refuse("A piece is between 1 byte and 192 KiB (before base64).");
    }
    let name = match plain_name(&a.name) {
        Ok(name) => name,
        Err(why) => return refuse(why),
    };
    let (rt2, root2) = (rt.clone(), root.to_path_buf());
    let upload_id = a.upload_id.clone();
    let (index, total) = (a.index, a.total);
    let outcome = spawn_blocking(move || -> Result<Value, String> {
        let uploads = &rt2.agent_uploads;
        let (id, first) = match upload_id {
            None => {
                if index != 0 {
                    return Err("Piece 0 comes first, without an upload_id.".into());
                }
                let id = uploads.begin(&root2, token, &name, total, uploads.limits().chunk_file, None)?;
                (id, true)
            }
            Some(id) => {
                if !id_ok(&id) {
                    return Err("That is not an upload id.".into());
                }
                (id, false)
            }
        };
        if !first {
            uploads.sweep_now(&root2);
            let state = lock(&uploads.state);
            let Some(p) = state.partial.iter().find(|p| p.id == id && p.token == token) else {
                return Err("You have no upload in progress with that id (it may have timed out). Start again with piece 0.".into());
            };
            if p.name != name || p.total != total {
                return Err("The name and total must be the same in every piece of one file.".into());
            }
            if index < p.next {
                return Err(format!("Piece {index} was already received. Send piece {} next.", p.next));
            }
            if index > p.next {
                return Err(format!("Piece {} is missing. Send piece {} next.", p.next, p.next));
            }
        }
        if let Err(why) = uploads.append(&root2, &id, &data) {
            uploads.abort(&root2, &id);
            return Err(why);
        }
        {
            let mut state = lock(&uploads.state);
            if let Some(p) = state.partial.iter_mut().find(|p| p.id == id) {
                p.next = index + 1;
            }
        }
        if index + 1 == total {
            let staged = uploads.finish(&root2, &id)?;
            let mut done = view(&staged, uploads.now());
            done["complete"] = json!(true);
            return Ok(done);
        }
        Ok(json!({"upload_id": id, "complete": false, "received_pieces": index + 1, "total": total, "next_index": index + 1}))
    })
    .await
    .map_err(|_| ToolError::Unavailable)?;
    match outcome {
        Ok(answer) => Ok(answer),
        Err(why) => refuse(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_become_plain_file_names_or_are_refused() {
        // The last part of any path, never a path.
        assert_eq!(plain_name("../x.png").unwrap(), "x.png");
        assert_eq!(plain_name("/etc/passwd.png").unwrap(), "passwd.png");
        assert_eq!(plain_name("C:\\Users\\me\\photo.jpg").unwrap(), "photo.jpg");
        assert_eq!(plain_name("a\0b.png").unwrap(), "a_b.png");
        assert_eq!(
            plain_name("tab\there\nnew.png").unwrap(),
            "tab_here_new.png"
        );
        // Leading dots go (no hidden files, no `..`); dots only is no name.
        assert_eq!(plain_name("...hidden.png").unwrap(), "hidden.png");
        assert!(plain_name("...").is_err());
        assert!(plain_name("..").is_err());
        assert!(plain_name("").is_err());
        assert!(plain_name("   ").is_err());
        // A folder is not a file.
        assert!(plain_name("photos/").unwrap_err().contains("folder"));
        assert!(plain_name("photos\\").unwrap_err().contains("folder"));
        // Computer clutter.
        assert!(plain_name(".DS_Store").unwrap_err().contains("clutter"));
        assert!(plain_name("__MACOSX").is_err());
        assert!(plain_name("dir/Thumbs.db").is_err());
        // Special characters and direction tricks are replaced.
        assert_eq!(plain_name("a:b*c?d.png").unwrap(), "a_b_c_d.png");
        assert_eq!(plain_name("evil\u{202e}gnp.exe").unwrap(), "evil_gnp.exe");
        // A long name is cut, keeping the extension.
        let long = format!("{}.jpeg", "x".repeat(300));
        let cut = plain_name(&long).unwrap();
        assert_eq!(cut.chars().count(), NAME_CHARS);
        assert!(cut.ends_with(".jpeg"));
    }

    #[test]
    fn the_name_says_what_the_content_is() {
        assert_eq!(named_for("photo.png", "jpg"), "photo.jpg");
        assert_eq!(named_for("notes", "txt"), "notes.txt");
        assert_eq!(named_for("a.b.mov", "mp4"), "a.b.mp4");
    }

    #[test]
    fn what_a_file_is_comes_from_its_bytes() {
        assert!(matches!(
            sniff(b"\x89PNG\r\n\x1a\n...."),
            Sniffed::Picture("png")
        ));
        assert!(matches!(sniff(b"PK\x03\x04abc"), Sniffed::Refused(_)));
        assert!(matches!(sniff(b"%PDF-1.7"), Sniffed::Refused(_)));
        assert!(matches!(
            sniff(b"RIFF\0\0\0\0WEBPVP8 "),
            Sniffed::Refused(_)
        ));
        assert!(matches!(
            sniff(b"\0\0\0\x18ftypheic\0\0\0\0"),
            Sniffed::Refused(_)
        ));
        assert!(matches!(
            sniff(b"\0\0\0\x18ftypqt  \0\0\0\0"),
            Sniffed::Video("mov")
        ));
        assert!(matches!(
            sniff(b"\0\0\0\x18ftypisom\0\0\0\0"),
            Sniffed::Video("mp4")
        ));
        assert!(matches!(sniff(b"<html><body>hi"), Sniffed::Text));
    }
}
