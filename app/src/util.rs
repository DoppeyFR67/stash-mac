//! Small AppKit helpers shared by the UI modules.

use objc2::rc::Retained;
use objc2_app_kit::{NSColor, NSImage};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } }
}

/// `0xAARRGGBB`, the notation the spec uses (from the WPF source).
pub fn argb(c: u32) -> Retained<NSColor> {
    let f = |shift: u32| ((c >> shift) & 0xFF) as f64 / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(f(16), f(8), f(0), f(24))
}

/// `open` a file, folder or URL with its default app.
pub fn open(target: &str) {
    if let Err(e) = std::process::Command::new("/usr/bin/open").arg(target).spawn() {
        tracing::warn!("open {target}: {e}");
    }
}

/// Run `f` on the main thread (from any thread).
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(f);
}

/// Run `f` on the main thread after `delay`. Capture main-thread objects with
/// `objc2::MainThreadBound` to send them.
pub fn after_main(delay: std::time::Duration, f: impl FnOnce() + Send + 'static) {
    let when = dispatch2::DispatchTime::try_from(delay).unwrap_or(dispatch2::DispatchTime::NOW);
    let _ = dispatch2::DispatchQueue::main().after(when, f);
}
