//! Clipboard history model and store for Stash (port of `ClipItem.cs`, `HistoryStore.cs` and `Format` from the
//! Windows app). Pure Rust: no threads, timers or UI. The app layer owns scheduling (save debounce, background
//! writes, PNG deletion) and calls into this crate.
//!
//! # Public API
//!
//! Types (re-exported at the crate root):
//! - `ClipKind { Text = 0, Image = 1, Files = 2 }` (serde: number).
//! - `ClipItem` with public fields `id, kind, text, html, rtf, image_file, image_width, image_height, files,
//!   created, source_app, source_exe, hash, pinned`. Serde form = Windows `history.json` element (PascalCase,
//!   that field order, nulls written, `Created` as .NET local ISO-8601 with 7 fractional digits).
//!   - Constructors: `ClipItem::new_text(text, html, rtf, app, exe, now)`, `new_files(files, app, exe, now)`,
//!     `new_image(w, h, hash, app, exe, now)` (id + `<Id>.png` file name generated), `ClipItem::default()`.
//!   - View helpers: `preview() -> String`, `is_text()`, `is_link()`, `swatch() -> Option<[u8; 3]>`,
//!     `has_thumbnail()`, `shows_files()`, `badge() -> Option<&'static str>`, `files_title()`,
//!     `files_subtitle()`, `meta(now) -> String`, `short_label()`, `matches(query)`,
//!     `thumbnail_path(images_dir) -> Option<PathBuf>`.
//! - `Timestamp = DateTime<FixedOffset>`, `now_local()`, `format_timestamp(&Timestamp)`,
//!   `parse_timestamp(&str) -> Option<Timestamp>`.
//! - `Filter { All, Pinned, Text, Images, Files }`: `ALL`, `label()`, `next()`, `prev()`, `accepts(&ClipItem)`.
//! - `History`:
//!   - `new()`, `from_items(Vec<ClipItem>)`, `load(&Path) -> Result<History, String>` (missing file = empty),
//!     `to_json() -> Vec<u8>`, `save_atomic(&Path) -> io::Result<()>`;
//!   - `insert(item) -> Vec<Arc<ClipItem>>` (returns trimmed unpinned items), `touch(hash, now) -> bool`,
//!     `touch_top_text(text, now) -> bool`, `remove(id) -> Option<Arc<ClipItem>>`, `toggle_pin(id) -> Option<bool>`,
//!     `clear_unpinned() -> Vec<Arc<ClipItem>>`, `filtered(filter, query) -> Vec<usize>`;
//!   - `items() -> &[Arc<ClipItem>]`, `get(id)`, `index_of(id)`, `len()`, `is_empty()`;
//!   - change tracking: `revision() -> u64`, `is_dirty() -> bool`, `mark_saved(revision)`; for background
//!     writes take `snapshot() -> (u64, Vec<Arc<ClipItem>>)` on the owning thread, call
//!     `items_to_json(&items)` and `write_atomic(path, &bytes)` on the worker, then `mark_saved(revision)`;
//!   - convenience for the watcher: `add_text(text, html, rtf, app, exe, now) -> AddOutcome`,
//!     `add_files(files, app, exe, now) -> AddOutcome`, `add_image(item, now) -> AddOutcome`
//!     (`AddOutcome { touched, removed }`; for `add_image`, `touched` means "delete the new PNG").
//! - `items_to_json(&[Arc<ClipItem>]) -> Vec<u8>`, `write_atomic(path, bytes)`, `is_storable_text(&str)`,
//!   `image_within_limit(w, h)`.
//! - Constants: `MAX_UNPINNED = 500`, `MAX_TEXT_CHARS = 10_000_000`, `MAX_RICH_CHARS = 2_000_000`,
//!   `MAX_IMAGE_PIXELS = 120_000_000`.
//!
//! Hashes (identical to Windows, uppercase hex): `text_hash(&str)`, `files_hash(&[impl AsRef<str>])`,
//! `image_hash(bgra, w, h)`; `new_id()` gives 32 lowercase hex characters.
//!
//! `format` module: `ago(created, now) -> String`, `size(bytes: u64) -> String`, `duration(secs: u64) -> String`.
//!
//! `html_fragment(&str) -> &str` strips a Windows CF_HTML header (see its docs).
//!
//! Lengths such as "600 chars" are UTF-16 code units, like .NET `string.Length`.

pub mod format;
mod hash;
mod html;
mod item;
mod store;
mod text;

pub use hash::{files_hash, image_hash, new_id, text_hash};
pub use html::html_fragment;
pub use item::{ClipItem, ClipKind, Timestamp, format_timestamp, now_local, parse_timestamp};
pub use store::{
    AddOutcome, Filter, History, MAX_IMAGE_PIXELS, MAX_RICH_CHARS, MAX_TEXT_CHARS, MAX_UNPINNED, image_within_limit,
    is_storable_text, items_to_json, write_atomic,
};

#[cfg(test)]
mod tests;
