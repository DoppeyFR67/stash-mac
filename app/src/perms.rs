//! macOS privacy permissions (TCC). Grants are keyed to the app's signature, which stays stable
//! across rebuilds (see packaging/bundle.sh).

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    /// Freeze the screen, record regions.
    pub screen_recording: bool,
    /// Post ⌘V into the app a history item is pasted into (Accessibility).
    pub post_events: bool,
}

pub fn status() -> Status {
    // SAFETY: plain C calls without arguments.
    unsafe { Status { screen_recording: CGPreflightScreenCaptureAccess(), post_events: CGPreflightPostEventAccess() } }
}

/// Show the system prompts for what is missing (the grants take effect after a restart).
pub fn request_screen_recording() {
    // SAFETY: plain C call.
    unsafe { CGRequestScreenCaptureAccess() };
}

pub fn request_post_events() {
    // SAFETY: plain C call.
    unsafe { CGRequestPostEventAccess() };
}
