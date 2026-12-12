//! The history list (port of `HistoryStore.cs`, minus threading, timers and file deletion).

use crate::item::{ClipItem, ClipKind, Timestamp};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Unpinned items kept; older unpinned items are dropped on insert. Pinned items never count or expire.
pub const MAX_UNPINNED: usize = 500;
/// Text longer than this (UTF-16 chars) is never stored.
pub const MAX_TEXT_CHARS: usize = 10_000_000;
/// HTML/RTF longer than this (UTF-16 chars) is stored as null.
pub const MAX_RICH_CHARS: usize = 2_000_000;
/// Images with more pixels than this are ignored.
pub const MAX_IMAGE_PIXELS: u64 = 120_000_000;

/// The history window's filter pills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Filter {
    #[default]
    All,
    Pinned,
    Text,
    Images,
    Files,
}

impl Filter {
    /// Pill order, left to right (Tab cycles through this).
    pub const ALL: [Filter; 5] = [Filter::All, Filter::Pinned, Filter::Text, Filter::Images, Filter::Files];

    /// The pill text.
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Pinned => "Pinned",
            Filter::Text => "Text",
            Filter::Images => "Images",
            Filter::Files => "Files",
        }
    }

    /// The next pill, wrapping (Tab).
    pub fn next(self) -> Filter {
        let i = Filter::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Filter::ALL[(i + 1) % Filter::ALL.len()]
    }

    /// The previous pill, wrapping (Shift+Tab).
    pub fn prev(self) -> Filter {
        let i = Filter::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Filter::ALL[(i + Filter::ALL.len() - 1) % Filter::ALL.len()]
    }

    /// Pinned = pinned items, Text = kind Text, Images = `has_thumbnail`, Files = kind Files.
    pub fn accepts(self, item: &ClipItem) -> bool {
        match self {
            Filter::All => true,
            Filter::Pinned => item.pinned,
            Filter::Text => item.kind == ClipKind::Text,
            Filter::Images => item.has_thumbnail(),
            Filter::Files => item.kind == ClipKind::Files,
        }
    }
}

/// Result of the `add_*` helpers.
#[derive(Debug, Default)]
pub struct AddOutcome {
    /// The content was already in the history: that item was moved to the top and re-dated. For
    /// `add_image` the caller must delete the PNG it just wrote for the rejected item.
    pub touched: bool,
    /// Unpinned items pushed out by the retention limit; the caller deletes their PNGs.
    pub removed: Vec<Arc<ClipItem>>,
}

/// True for text worth storing: not whitespace-only and at most `MAX_TEXT_CHARS`.
pub fn is_storable_text(text: &str) -> bool {
    !text.trim().is_empty() && !crate::text::utf16_len_gt(text, MAX_TEXT_CHARS)
}

/// True for images within `MAX_IMAGE_PIXELS`.
pub fn image_within_limit(width: u32, height: u32) -> bool {
    u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS
}

/// The ordered history, newest first. Every mutation bumps a revision counter; `is_dirty` says whether
/// anything changed since the last successful save.
#[derive(Debug, Default)]
pub struct History {
    items: Vec<Arc<ClipItem>>,
    revision: u64,
    saved_revision: AtomicU64,
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    /// Reads `history.json`. A missing file gives an empty history; an unreadable or unparsable file is an `Err`
    /// (the caller should keep the broken file around rather than overwrite it).
    pub fn load(path: &Path) -> Result<History, String> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(History::new()),
            Err(e) => return Err(format!("reading {}: {e}", path.display())),
        };
        let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        let items: Option<Vec<ClipItem>> =
            serde_json::from_slice(body).map_err(|e| format!("parsing {}: {e}", path.display()))?;
        Ok(History::from_items(items.unwrap_or_default()))
    }

    /// A clean (not dirty) history holding `items` as given (newest first).
    pub fn from_items(items: Vec<ClipItem>) -> History {
        History { items: items.into_iter().map(Arc::new).collect(), revision: 0, saved_revision: AtomicU64::new(0) }
    }

    /// The `history.json` bytes: a compact JSON array in the Windows schema.
    pub fn to_json(&self) -> Vec<u8> {
        items_to_json(&self.items)
    }

    /// Cheap copy of the current state for a background save: (revision, items). O(n) refcount bumps.
    pub fn snapshot(&self) -> (u64, Vec<Arc<ClipItem>>) {
        (self.revision, self.items.clone())
    }

    /// Writes `<path>.tmp` then renames it over `path`, and marks the revision that was written as saved.
    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        let revision = self.revision;
        write_atomic(path, &self.to_json())?;
        self.mark_saved(revision);
        Ok(())
    }

    /// Bumped by every change. A background writer gets it together with the items from `snapshot()` and calls
    /// `mark_saved` with it after a successful `write_atomic`.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Records that the state at `revision` is on disk.
    pub fn mark_saved(&self, revision: u64) {
        self.saved_revision.fetch_max(revision, Ordering::AcqRel);
    }

    /// True when there are changes that were not saved yet.
    pub fn is_dirty(&self) -> bool {
        self.saved_revision.load(Ordering::Acquire) != self.revision
    }

    fn bump(&mut self) {
        self.revision += 1;
    }

    pub fn items(&self) -> &[Arc<ClipItem>] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&ClipItem> {
        self.items.iter().find(|i| i.id == id).map(|a| &**a)
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }

    /// Puts `item` at the top, then drops every unpinned item past the 500th. The dropped items are returned
    /// (newest of them first) so the caller can delete their PNGs.
    pub fn insert(&mut self, item: ClipItem) -> Vec<Arc<ClipItem>> {
        self.items.insert(0, Arc::new(item));
        self.bump();
        let unpinned = self.items.iter().filter(|i| !i.pinned).count();
        if unpinned <= MAX_UNPINNED {
            return Vec::new();
        }
        let old = std::mem::take(&mut self.items);
        self.items.reserve(old.len());
        let (mut seen, mut removed) = (0usize, Vec::with_capacity(unpinned - MAX_UNPINNED));
        for it in old {
            let keep = it.pinned || {
                seen += 1;
                seen <= MAX_UNPINNED
            };
            if keep {
                self.items.push(it);
            } else {
                removed.push(it);
            }
        }
        removed
    }

    /// Copying something that is already in the history: the first item with this hash gets `Created = now`
    /// and moves to the top. Nothing else changes. Returns whether a match was found.
    pub fn touch(&mut self, hash: &str, now: Timestamp) -> bool {
        match self.items.iter().position(|i| i.hash.as_deref() == Some(hash)) {
            Some(index) => {
                self.touch_index(index, now);
                true
            }
            None => false,
        }
    }

    /// Fast path for the common repeat copy: the top item is text with identical content, so no hashing.
    pub fn touch_top_text(&mut self, text: &str, now: Timestamp) -> bool {
        match self.items.first() {
            Some(top) if top.kind == ClipKind::Text && top.text.as_deref() == Some(text) => {
                self.touch_index(0, now);
                true
            }
            _ => false,
        }
    }

    fn touch_index(&mut self, index: usize, now: Timestamp) {
        Arc::make_mut(&mut self.items[index]).created = now;
        self.items[..=index].rotate_right(1);
        self.bump();
    }

    /// Adds copied text, deduplicating by content (top-item fast path first, then the hash).
    pub fn add_text(
        &mut self,
        text: String,
        html: Option<String>,
        rtf: Option<String>,
        source_app: Option<String>,
        source_exe: Option<String>,
        now: Timestamp,
    ) -> AddOutcome {
        if self.touch_top_text(&text, now) || self.touch(&crate::text_hash(&text), now) {
            return AddOutcome { touched: true, removed: Vec::new() };
        }
        let removed = self.insert(ClipItem::new_text(text, html, rtf, source_app, source_exe, now));
        AddOutcome { touched: false, removed }
    }

    /// Adds copied files, deduplicating by the joined paths.
    pub fn add_files(
        &mut self,
        files: Vec<String>,
        source_app: Option<String>,
        source_exe: Option<String>,
        now: Timestamp,
    ) -> AddOutcome {
        if self.touch(&crate::files_hash(&files), now) {
            return AddOutcome { touched: true, removed: Vec::new() };
        }
        let removed = self.insert(ClipItem::new_files(files, source_app, source_exe, now));
        AddOutcome { touched: false, removed }
    }

    /// Adds an image item whose PNG is already written. If an item with the same hash exists it is touched
    /// instead (`touched` = true) and the caller should delete the new PNG.
    pub fn add_image(&mut self, item: ClipItem, now: Timestamp) -> AddOutcome {
        if item.hash.as_deref().is_some_and(|h| self.touch(h, now)) {
            return AddOutcome { touched: true, removed: Vec::new() };
        }
        let removed = self.insert(item);
        AddOutcome { touched: false, removed }
    }

    /// Deletes an item and returns it (so its PNG can be deleted).
    pub fn remove(&mut self, id: &str) -> Option<Arc<ClipItem>> {
        let index = self.index_of(id)?;
        self.bump();
        Some(self.items.remove(index))
    }

    /// Flips `Pinned`; returns the new state, or `None` for an unknown id.
    pub fn toggle_pin(&mut self, id: &str) -> Option<bool> {
        let index = self.index_of(id)?;
        let item = Arc::make_mut(&mut self.items[index]);
        item.pinned = !item.pinned;
        let pinned = item.pinned;
        self.bump();
        Some(pinned)
    }

    /// Removes every unpinned item and returns them (in list order) so their PNGs can be deleted.
    pub fn clear_unpinned(&mut self) -> Vec<Arc<ClipItem>> {
        if self.items.iter().all(|i| i.pinned) {
            return Vec::new();
        }
        let (kept, removed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|i| i.pinned);
        self.items = kept;
        self.bump();
        removed
    }

    /// Indices (in list order) of the items passing `filter` and the search `query` (trimmed here).
    pub fn filtered(&self, filter: Filter, query: &str) -> Vec<usize> {
        let query = query.trim();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| filter.accepts(i) && i.matches(query))
            .map(|(idx, _)| idx)
            .collect()
    }
}

/// The `history.json` bytes for `items` (callable off the main thread on a `snapshot`).
pub fn items_to_json(items: &[Arc<ClipItem>]) -> Vec<u8> {
    // Vec<&ClipItem> serialises identically to Vec<ClipItem>, without serde's "rc" feature.
    let refs: Vec<&ClipItem> = items.iter().map(|a| &**a).collect();
    serde_json::to_vec(&refs).expect("ClipItem serialization cannot fail")
}

/// Writes `bytes` to `<path>.tmp` and renames it over `path`. Usable from a background thread with the bytes
/// of `History::to_json` or `items_to_json`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
