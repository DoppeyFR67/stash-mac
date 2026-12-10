//! Developer tool (cargo feature `snapshot`): `stash --snapshot DIR` shows each window with
//! made-up history over a colourful backdrop, in light and dark mode and with Reduce
//! Transparency and Increase Contrast, and saves PNGs to DIR. It captures only its own windows,
//! so it needs no Screen Recording permission. Its history and settings live in DIR/data; it
//! registers no hotkeys and never reads the clipboard.

use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSColor, NSPanel, NSScreen, NSStatusWindowLevel, NSView, NSWindow,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use stash_history::{ClipItem, Filter, History, now_local};

use crate::settings::Settings;
use crate::ui::{self, A11y, Weight};
use crate::util::rect;
use crate::{app, clip, img, logging, paths, toast};

/// Set while the tool runs: the clipboard is not watched.
pub static ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn run(dir: &Path) -> Result<()> {
    ACTIVE.store(true, Ordering::Relaxed);
    std::fs::create_dir_all(dir)?;
    let dir = dir.canonicalize()?;
    let data = dir.join("data");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data)?;
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("STASH_DATA_DIR", &data) };
    paths::ensure()?;
    logging::init(&paths::log());
    let photo = fake_history()?;

    let mtm = MainThreadMarker::new().context("main thread")?;
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    ns_app.finishLaunching();
    app::create(Settings::default())?;

    let screen = NSScreen::mainScreen(mtm).context("a screen")?;
    let vf = screen.visibleFrame();
    let (bw, bh) = ((vf.size.width - 60.0).min(1100.0), (vf.size.height - 40.0).min(720.0));
    let back = rect(vf.origin.x + (vf.size.width - bw) / 2.0, vf.origin.y + (vf.size.height - bh) / 2.0, bw, bh);
    let backdrop = backdrop(mtm, back);
    let split = back.origin.x + bw * 0.4;
    let thumb = img::nsimage(&photo, 2.0);

    for (mode, name) in [(unsafe { NSAppearanceNameAqua }, "light"), (unsafe { NSAppearanceNameDarkAqua }, "dark")] {
        ns_app.setAppearance(NSAppearance::appearanceNamed(mode).as_deref());
        let variants = [
            ("", A11y::default()),
            ("-reduce-transparency", A11y { reduce_transparency: true, ..A11y::default() }),
            ("-increase-contrast", A11y { increase_contrast: true, ..A11y::default() }),
        ];
        for (suffix, a) in variants {
            ui::override_a11y(Some(a));
            let origin = CGPoint { x: split - 384.0 / 2.0, y: back.origin.y + (bh - 560.0) / 2.0 };
            if let Some(w) = clip::panel_snapshot(origin, "", Filter::All, 1, Some(3)) {
                pump(0.9);
                capture(mtm, &w, 30.0, &dir.join(format!("history-{name}{suffix}.png")))?;
            }
            clip::hide_panel_now();
            let t = toast::snapshot("Screenshot copied", "Saved to Pictures/Stash", Some(&thumb), CGPoint { x: split - 150.0, y: back.origin.y + 60.0 });
            let c = toast::snapshot("Copied", "", None, CGPoint { x: split - 125.0, y: back.origin.y + 200.0 });
            pump(0.6);
            for (panel, kind) in [(&t, "image"), (&c, "check")] {
                if let Some(p) = panel {
                    capture(mtm, p, 30.0, &dir.join(format!("toast-{kind}-{name}{suffix}.png")))?;
                }
            }
            for p in [t, c].into_iter().flatten() {
                p.orderOut(None);
            }
        }
        ui::override_a11y(Some(A11y::default()));
        let origin = CGPoint { x: split - 384.0 / 2.0, y: back.origin.y + (bh - 560.0) / 2.0 };
        if let Some(w) = clip::panel_snapshot(origin, "no such thing", Filter::All, 0, None) {
            pump(0.7);
            capture(mtm, &w, 30.0, &dir.join(format!("history-empty-{name}.png")))?;
        }
        clip::hide_panel_now();
        if let Some(w) = clip::panel_snapshot(origin, "", Filter::Pinned, 0, None) {
            pump(0.7);
            capture(mtm, &w, 30.0, &dir.join(format!("history-pinned-{name}.png")))?;
        }
        clip::hide_panel_now();
        if let Some(w) = crate::prefs::snapshot(CGPoint { x: split - 230.0, y: back.origin.y + 150.0 }) {
            w.setLevel(NSStatusWindowLevel);
            pump(0.8);
            capture(mtm, &w, 30.0, &dir.join(format!("settings-{name}.png")))?;
            w.orderOut(None);
        }
    }
    backdrop.orderOut(None);
    println!("snapshots in {}", dir.display());
    Ok(())
}

/// Let AppKit lay out, draw and composite for `secs`.
fn pump(secs: f64) {
    let until = NSDate::dateWithTimeIntervalSinceNow(secs);
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f64() < secs {
        // SAFETY: reading an immutable Foundation constant.
        if !NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

type CreateImage = unsafe extern "C" fn(CGRect, u32, u32, u32) -> *mut CGImage;

/// Save `window` and our own windows under it (the backdrop), `margin` around it for the shadow.
fn capture(mtm: MainThreadMarker, window: &NSWindow, margin: f64, out: &Path) -> Result<()> {
    // Deprecated in the macOS 15 SDK but still there; the replacement (ScreenCaptureKit) asks
    // for Screen Recording even for our own windows.
    // SAFETY: looking up a C function by name.
    let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
    if sym.is_null() {
        bail!("CGWindowListCreateImage is gone");
    }
    // SAFETY: the symbol is CGWindowListCreateImage, which has this signature.
    let create: CreateImage = unsafe { std::mem::transmute(sym) };
    let primary_h = NSScreen::screens(mtm).firstObject().map_or(0.0, |s| s.frame().size.height);
    let f = window.frame();
    let r = CGRect {
        origin: CGPoint { x: f.origin.x - margin, y: primary_h - (f.origin.y + f.size.height) - margin },
        size: CGSize { width: f.size.width + 2.0 * margin, height: f.size.height + 2.0 * margin },
    };
    // On screen below the window, plus the window; best resolution.
    // SAFETY: valid arguments; the result is +1 (Create rule) or null.
    let raw = unsafe { create(r, 4 | 8, window.windowNumber() as u32, 8) };
    let Some(raw) = NonNull::new(raw) else { bail!("no image for {}", out.display()) };
    // SAFETY: a +1 CGImage from a Create function.
    let image = unsafe { CFRetained::from_raw(raw) };
    let png = img::png(&image).context("encode PNG")?;
    std::fs::write(out, png)?;
    println!("{}", out.display());
    Ok(())
}

/// White with text on the left, saturated stripes on the right and a dark band at the bottom:
/// the brightest and the busiest things glass has to stay readable over.
fn backdrop(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSPanel> {
    let (w, h) = (frame.size.width, frame.size.height);
    let panel = ui::floating_panel(mtm, frame, true);
    panel.setLevel(NSStatusWindowLevel - 1);
    panel.setHasShadow(false);
    panel.setOpaque(true);
    panel.setBackgroundColor(Some(&NSColor::whiteColor()));
    let root = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, w, h));
    let left = w * 0.4;
    let mut y = h - 40.0;
    while y > 150.0 {
        let l = ui::label(mtm, "The quick brown fox jumps over the lazy dog. 0123456789", 17.0, Weight::Regular, &NSColor::blackColor());
        l.setFrame(rect(16.0, y, left - 24.0, 22.0));
        root.addSubview(&l);
        y -= 30.0;
    }
    let stripes = [0xFFFF_D60A, 0xFFFF_375F, 0xFF0A_84FF, 0xFF30_D158, 0xFF1C_1C1E, 0xFFBF_5AF2, 0xFFFF_9F0A, 0xFFFF_FFFF];
    let sw = (w - left) / stripes.len() as f64;
    for (i, c) in stripes.iter().enumerate() {
        root.addSubview(&ui::rounded_view(mtm, rect(left + i as f64 * sw, 140.0, sw, h - 140.0), *c, 0.0, None));
    }
    root.addSubview(&ui::rounded_view(mtm, rect(0.0, 0.0, w, 140.0), 0xFF2C_2C2E, 0.0, None));
    let l = ui::label(mtm, "Dark content under the glass", 22.0, Weight::Bold, &NSColor::whiteColor());
    l.setFrame(rect(16.0, 50.0, w - 32.0, 30.0));
    root.addSubview(&l);
    panel.setContentView(Some(&root));
    panel.orderFrontRegardless();
    panel
}

/// A history of every kind of row; returns the photo used for the image item.
fn fake_history() -> Result<CFRetained<CGImage>> {
    let now = now_local();
    let ago = |mins: u64| now - std::time::Duration::from_secs(mins * 60);
    let app = |name: &str, path: &str| (Some(name.to_string()), Some(path.to_string()));
    let text = |t: &str, (a, e): (Option<String>, Option<String>), mins: u64| ClipItem::new_text(t.into(), None, None, a, e, ago(mins));

    let (pw, ph) = (1200usize, 760usize);
    let mut px = vec![0u8; pw * ph * 4];
    for y in 0..ph {
        for x in 0..pw {
            let (fx, fy) = (x as f64 / pw as f64, y as f64 / ph as f64);
            let d = ((fx - 0.65).powi(2) + (fy - 0.4).powi(2)).sqrt();
            let sun = (1.0 - d * 4.0).max(0.0);
            let r = (40.0 + 180.0 * fx + 200.0 * sun).min(255.0);
            let g = (90.0 + 60.0 * (1.0 - fy) + 160.0 * sun).min(255.0);
            let b = (200.0 - 120.0 * fy + 40.0 * sun).min(255.0);
            let i = (y * pw + x) * 4;
            px[i..i + 4].copy_from_slice(&[b as u8, g as u8, r as u8, 255]);
        }
    }
    let photo = img::from_bgra(&px, pw, ph, pw * 4).context("make the photo")?;
    let image = ClipItem::new_image(pw as u32, ph as u32, "snapshot-photo".into(), Some("Stash".into()), None, ago(9));
    if let Some(path) = image.thumbnail_path(&paths::images()) {
        std::fs::write(path, img::png(&photo).context("encode the photo")?)?;
    }
    let safari = app("Safari", "/Applications/Safari.app");
    let notes = app("Notes", "/System/Applications/Notes.app");
    let terminal = app("Terminal", "/System/Applications/Utilities/Terminal.app");
    let finder = app("Finder", "/System/Library/CoreServices/Finder.app");
    let mut pinned = text("ssh deploy@build.example.com -p 2222", terminal.clone(), 600);
    pinned.pinned = true;
    let items = vec![
        text("https://developer.apple.com/design/human-interface-guidelines/materials", safari.clone(), 1),
        text(
            "Liquid Glass is a material that blurs what is behind it and reflects the colour around it.\nIt keeps controls readable over any content, light or dark.",
            notes.clone(),
            4,
        ),
        image,
        text("#0A84FF", terminal.clone(), 15),
        ClipItem::new_files(vec!["/Users/Shared/Project Plan.pdf".into()], finder.0.clone(), finder.1.clone(), ago(32)),
        pinned,
        text("Meeting moved to 3:30, same room.", notes, 95),
        ClipItem::new_files(
            vec!["/Users/Shared/a.txt".into(), "/Users/Shared/b.txt".into(), "/Users/Shared/c.txt".into()],
            finder.0,
            finder.1,
            ago(200),
        ),
        text("let total: f64 = items.iter().map(|i| i.price).sum();", terminal, 1500),
        text("https://www.apple.com/macos/", safari, 3000),
    ];
    History::from_items(items).save_atomic(&paths::history())?;
    Ok(photo)
}
