//! `ClipItem`: the history record and its view helpers (port of `ClipItem.cs`).

use crate::format;
use crate::hash::new_id;
use crate::text::{
    contains_ignore_case, extension, file_name, is_http_url, thousands, truncate_utf16, utf16_len, utf16_len_gt,
};
use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, TimeZone, Timelike, Utc};
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::path::{Path, PathBuf};

/// A moment in local time with its UTC offset (what .NET `DateTime.Now` serialises to).
pub type Timestamp = DateTime<FixedOffset>;

/// The current local time.
pub fn now_local() -> Timestamp {
    Local::now().fixed_offset()
}

/// What a history item holds. Serialised as the number 0, 1 or 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ClipKind {
    #[default]
    Text = 0,
    Image = 1,
    Files = 2,
}

impl Serialize for ClipKind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for ClipKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = ClipKind;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a ClipKind number (0 Text, 1 Image, 2 Files)")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<ClipKind, E> {
                match v {
                    0 => Ok(ClipKind::Text),
                    1 => Ok(ClipKind::Image),
                    2 => Ok(ClipKind::Files),
                    _ => Err(E::custom(format!("invalid ClipKind {v}"))),
                }
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<ClipKind, E> {
                u64::try_from(v).map_err(|_| E::custom(format!("invalid ClipKind {v}"))).and_then(|v| self.visit_u64(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<ClipKind, E> {
                match v {
                    "Text" => Ok(ClipKind::Text),
                    "Image" => Ok(ClipKind::Image),
                    "Files" => Ok(ClipKind::Files),
                    _ => Err(E::custom(format!("invalid ClipKind {v}"))),
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// Formats like .NET's round-trip local time: `2026-10-18T13:32:11.1234567+02:00` (always 7 fractional digits).
pub fn format_timestamp(t: &Timestamp) -> String {
    let nanos = t.nanosecond() % 1_000_000_000;
    format!("{}.{:07}{}", t.format("%Y-%m-%dT%H:%M:%S"), nanos / 100, t.format("%:z"))
}

/// Parses the `Created` field: ISO-8601 with an offset or `Z` (any number of fractional digits, or none), or
/// without an offset (treated as local time, as .NET does for `DateTimeKind.Unspecified`).
pub fn parse_timestamp(s: &str) -> Option<Timestamp> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t);
    }
    let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()?;
    Some(
        Local
            .from_local_datetime(&naive)
            .earliest()
            .map(|t| t.fixed_offset())
            .unwrap_or_else(|| Utc.from_utc_datetime(&naive).fixed_offset()),
    )
}

mod ts_serde {
    use super::*;

    pub fn serialize<S: Serializer>(t: &Timestamp, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_timestamp(t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
        let s = String::deserialize(d)?;
        parse_timestamp(&s).ok_or_else(|| de::Error::custom(format!("invalid Created timestamp {s:?}")))
    }
}

const IMAGE_EXTENSIONS: [&str; 6] = [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"];

/// One clipboard history entry. The serde form is exactly the Windows `history.json` element: PascalCase keys
/// in this order, nulls written, `Kind` as a number, `Created` as .NET local ISO-8601.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ClipItem {
    pub id: String,
    pub kind: ClipKind,
    pub text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub image_file: Option<String>,
    pub image_width: i32,
    pub image_height: i32,
    pub files: Option<Vec<String>>,
    #[serde(with = "ts_serde")]
    pub created: Timestamp,
    pub source_app: Option<String>,
    pub source_exe: Option<String>,
    pub hash: Option<String>,
    pub pinned: bool,
}

impl Default for ClipItem {
    fn default() -> Self {
        ClipItem {
            id: new_id(),
            kind: ClipKind::Text,
            text: None,
            html: None,
            rtf: None,
            image_file: None,
            image_width: 0,
            image_height: 0,
            files: None,
            created: now_local(),
            source_app: None,
            source_exe: None,
            hash: None,
            pinned: false,
        }
    }
}

impl ClipItem {
    /// A new text item. `hash` is computed from `text`; `html`/`rtf` over `MAX_RICH_CHARS` are dropped.
    pub fn new_text(
        text: String,
        html: Option<String>,
        rtf: Option<String>,
        source_app: Option<String>,
        source_exe: Option<String>,
        now: Timestamp,
    ) -> ClipItem {
        let keep = |s: Option<String>| s.filter(|s| !utf16_len_gt(s, crate::MAX_RICH_CHARS));
        ClipItem {
            kind: ClipKind::Text,
            hash: Some(crate::text_hash(&text)),
            html: keep(html),
            rtf: keep(rtf),
            text: Some(text),
            source_app,
            source_exe,
            created: now,
            ..ClipItem::default()
        }
    }

    /// A new files item (hash computed from the paths).
    pub fn new_files(
        files: Vec<String>,
        source_app: Option<String>,
        source_exe: Option<String>,
        now: Timestamp,
    ) -> ClipItem {
        ClipItem {
            kind: ClipKind::Files,
            hash: Some(crate::files_hash(&files)),
            files: Some(files),
            source_app,
            source_exe,
            created: now,
            ..ClipItem::default()
        }
    }

    /// A new image item whose PNG will live at `images/<Id>.png`. `hash` is the precomputed `image_hash`.
    pub fn new_image(
        width: u32,
        height: u32,
        hash: String,
        source_app: Option<String>,
        source_exe: Option<String>,
        now: Timestamp,
    ) -> ClipItem {
        let id = new_id();
        ClipItem {
            kind: ClipKind::Image,
            image_file: Some(format!("{id}.png")),
            id,
            image_width: width as i32,
            image_height: height as i32,
            hash: Some(hash),
            source_app,
            source_exe,
            created: now,
            ..ClipItem::default()
        }
    }

    pub fn is_text(&self) -> bool {
        self.kind == ClipKind::Text
    }

    fn single_file(&self) -> Option<&str> {
        match (self.kind, self.files.as_deref()) {
            (ClipKind::Files, Some([one])) => Some(one.as_str()),
            _ => None,
        }
    }

    /// An image item, or a files item with exactly one image file (png jpg jpeg gif bmp webp).
    pub fn has_thumbnail(&self) -> bool {
        self.kind == ClipKind::Image
            || self.single_file().is_some_and(|f| IMAGE_EXTENSIONS.iter().any(|e| extension(f).eq_ignore_ascii_case(e)))
    }

    /// A files item that gets the tile + title/subtitle layout (no thumbnail).
    pub fn shows_files(&self) -> bool {
        self.kind == ClipKind::Files && !self.has_thumbnail()
    }

    /// "GIF" for a single `.gif` file.
    pub fn badge(&self) -> Option<&'static str> {
        self.single_file().filter(|f| extension(f).eq_ignore_ascii_case(".gif")).map(|_| "GIF")
    }

    /// The list-row preview: first 600 chars, CRLF to LF, tabs to spaces, trailing spaces trimmed per line,
    /// empty lines dropped, first 4 lines joined with `\n`. Empty for items without text.
    pub fn preview(&self) -> String {
        let Some(text) = self.text.as_deref() else { return String::new() };
        let t = truncate_utf16(text, 600).replace("\r\n", "\n").replace('\t', " ");
        let lines: Vec<&str> = t.split('\n').map(str::trim_end).filter(|l| !l.is_empty()).take(4).collect();
        lines.join("\n").trim().to_string()
    }

    /// Text under 2000 chars with no space (after trimming) that is an absolute http(s) URL.
    pub fn is_link(&self) -> bool {
        let Some(text) = self.text.as_deref().filter(|_| self.is_text()) else { return false };
        if utf16_len_gt(text, 1999) {
            return false;
        }
        let t = text.trim();
        !t.contains(' ') && is_http_url(t)
    }

    /// The colour for text of at most 8 chars that is a `#RRGGBB`, `RRGGBB`, `#RGB` or `RGB` hex colour.
    pub fn swatch(&self) -> Option<[u8; 3]> {
        let text = self.text.as_deref().filter(|_| self.is_text())?;
        if utf16_len_gt(text, 8) {
            return None;
        }
        let t = text.trim();
        let hex = t.strip_prefix('#').unwrap_or(t).as_bytes();
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let v = |b: u8| (b as char).to_digit(16).unwrap() as u8;
        match hex.len() {
            6 => Some([v(hex[0]) << 4 | v(hex[1]), v(hex[2]) << 4 | v(hex[3]), v(hex[4]) << 4 | v(hex[5])]),
            3 => Some([v(hex[0]) * 17, v(hex[1]) * 17, v(hex[2]) * 17]),
            _ => None,
        }
    }

    /// The file name for one file, otherwise "N items". Empty for non-files items.
    pub fn files_title(&self) -> String {
        match self.files.as_deref() {
            None => String::new(),
            Some([one]) => display_name(one).to_string(),
            Some(many) => format!("{} items", many.len()),
        }
    }

    /// The parent folder for one file, otherwise the first 3 names comma-joined (plus "…" if there are more).
    pub fn files_subtitle(&self) -> String {
        match self.files.as_deref() {
            None => String::new(),
            Some([one]) => parent_dir(one),
            Some(many) => {
                let names: Vec<&str> = many.iter().take(3).map(|f| display_name(f)).collect();
                let mut s = names.join(", ");
                if many.len() > 3 {
                    s.push('…');
                }
                s
            }
        }
    }

    /// Meta line parts joined with "  ·  ": source app, age, "W × H" (images), "N,NNN chars" (text over 600).
    pub fn meta(&self, now: Timestamp) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if let Some(app) = self.source_app.as_deref().filter(|a| !a.is_empty()) {
            parts.push(app.to_string());
        }
        parts.push(format::ago(self.created, now));
        if self.kind == ClipKind::Image && self.image_width > 0 {
            parts.push(format!("{} × {}", self.image_width, self.image_height));
        }
        if let Some(text) = self.text.as_deref().filter(|_| self.is_text())
            && utf16_len_gt(text, 600)
        {
            parts.push(format!("{} chars", thousands(utf16_len(text))));
        }
        parts.join("  ·  ")
    }

    /// Toast label: text = first preview line (60 chars + "…"), image = "Image · W × H", files = the files title.
    pub fn short_label(&self) -> String {
        match self.kind {
            ClipKind::Text => {
                let preview = self.preview();
                let first = preview.split('\n').next().unwrap_or("");
                if utf16_len_gt(first, 60) { format!("{}…", truncate_utf16(first, 60)) } else { first.to_string() }
            }
            ClipKind::Image => format!("Image · {} × {}", self.image_width, self.image_height),
            ClipKind::Files => self.files_title(),
        }
    }

    /// Search match (case-insensitive substring). An empty query matches everything; callers trim the query
    /// first. Source app matches for every kind; files match on the full path; text on the text; an image
    /// matches if the query is a substring of "image screenshot picture".
    pub fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        if self.source_app.as_deref().is_some_and(|a| contains_ignore_case(a, query)) {
            return true;
        }
        match self.kind {
            ClipKind::Files => {
                self.files.as_deref().is_some_and(|fs| fs.iter().any(|f| contains_ignore_case(f, query)))
            }
            ClipKind::Text => self.text.as_deref().is_some_and(|t| contains_ignore_case(t, query)),
            ClipKind::Image => contains_ignore_case("image screenshot picture", query),
        }
    }

    /// The file to decode for the row thumbnail: `images_dir/<ImageFile>` for images, the file itself for a
    /// single image file; `None` when the item has no thumbnail.
    pub fn thumbnail_path(&self, images_dir: &Path) -> Option<PathBuf> {
        if !self.has_thumbnail() {
            return None;
        }
        match self.kind {
            ClipKind::Image => Some(images_dir.join(self.image_file.as_deref().unwrap_or(""))),
            _ => self.single_file().map(PathBuf::from),
        }
    }
}

fn trim_seps(p: &str) -> &str {
    p.trim_end_matches(['/', '\\'])
}

/// Last path component, ignoring trailing separators; falls back to the whole path for roots.
fn display_name(p: &str) -> &str {
    let name = file_name(trim_seps(p));
    if name.is_empty() { p } else { name }
}

/// Parent directory of a path (either separator style); empty when there is none.
fn parent_dir(p: &str) -> String {
    let t = trim_seps(p);
    match t.rfind(['/', '\\']) {
        None => String::new(),
        Some(0) => t[..1].to_string(),
        Some(i) => {
            let parent = &t[..i];
            if parent.ends_with(':') { format!("{}{}", parent, &t[i..=i]) } else { parent.to_string() }
        }
    }
}
