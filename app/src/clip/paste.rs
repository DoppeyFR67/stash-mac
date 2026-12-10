//! Paste a history item (SPEC §2 "Paste flow"): write the pasteboard, then, when the history was
//! opened over an app, wait for the hotkey's modifiers to come up and post ⌘V into that app.

use std::time::{Duration, Instant};

use objc2_app_kit::NSWorkspace;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation};
use stash_history::{ClipItem, ClipKind};

use super::{Clip, Target, pboard};
use crate::util::on_main;
use crate::{paths, perms, toast};

const KEY_V: u16 = 9;

pub fn paste(clip: &Clip, item: &ClipItem, plain: bool, target: Option<Target>) {
    let written = match write(clip, item, plain) {
        Ok(count) => count,
        Err(e) => {
            tracing::warn!("paste {}: {e}", item.id);
            toast::show("Couldn’t copy this item", "The clipboard or source file is unavailable.", None);
            return;
        }
    };
    if item.kind == ClipKind::Image
        && let Some(h) = &item.hash
    {
        clip.touch(h);
    }
    tracing::info!("paste {:?}{} -> {:?}", item.kind, if plain { " (plain)" } else { "" }, target.map(|t| t.pid));
    let Some(target) = target else {
        let thumb = if item.has_thumbnail() { clip.thumbnail(item) } else { None };
        toast::show("Copied to clipboard", &item.short_label(), thumb.as_deref());
        return;
    };
    if !perms::status().post_events {
        toast::show("Copied to clipboard", "Press ⌘V to paste. Allow Stash under Accessibility to paste for you.", None);
        return;
    }
    std::thread::spawn(move || {
        wait_for_modifiers(Duration::from_millis(800));
        std::thread::sleep(Duration::from_millis(45));
        on_main(move || {
            let front = NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier());
            if front != Some(target.pid) {
                tracing::info!("paste skipped: the target app is no longer in front");
            } else if pboard::change_count() != written {
                tracing::info!("paste skipped: the clipboard changed meanwhile");
            } else {
                post_cmd_v();
                tracing::info!("pasted into pid {}", target.pid);
            }
        });
    });
}

fn write(clip: &Clip, item: &ClipItem, plain: bool) -> Result<isize, String> {
    match item.kind {
        ClipKind::Text => {
            let text = item.text.as_deref().ok_or("no text")?;
            Ok(pboard::write_text(text, item.html.as_deref(), item.rtf.as_deref(), plain))
        }
        ClipKind::Image => {
            let path = item.thumbnail_path(&paths::images()).ok_or("no image file")?;
            let png = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(pboard::write_png(&png, clip.token()))
        }
        ClipKind::Files => {
            let files = item.files.as_deref().unwrap_or_default();
            pboard::write_files(files).ok_or_else(|| "a file no longer exists".to_string())
        }
    }
}

fn wait_for_modifiers(limit: Duration) {
    let mods = CGEventFlags::MaskCommand
        | CGEventFlags::MaskShift
        | CGEventFlags::MaskControl
        | CGEventFlags::MaskAlternate;
    let start = Instant::now();
    while start.elapsed() < limit
        && CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState).intersects(mods)
    {
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn post_cmd_v() {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
    for down in [true, false] {
        let ev = CGEvent::new_keyboard_event(source.as_deref(), KEY_V, down);
        CGEvent::set_flags(ev.as_deref(), CGEventFlags::MaskCommand);
        CGEvent::post(CGEventTapLocation::HIDEventTap, ev.as_deref());
    }
}
