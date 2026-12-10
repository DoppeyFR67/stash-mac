//! Screen recording (SPEC §4–5): GIF and MP4 of a region, the recording frame and pill, the
//! pointer stick. Entry points used by the rest of the app; the implementation lives in the
//! submodules behind the `record` feature.

use objc2_core_foundation::CGRect;

#[cfg(feature = "record")]
mod imp;

/// A region of one display: `rect` in that display's points with a top-left origin (the
/// coordinate space of `SCStreamConfiguration.sourceRect`), `scale` = pixels per point.
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub display: u32,
    pub rect: CGRect,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gif,
    Video,
}

/// Start recording `region` (the capture overlay has already closed). Main thread.
// Only the capture overlay calls this; without it (a `record`-only build) keep the recorder
// checked as live code rather than warning about all of it.
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub fn start(region: Region, kind: Kind) {
    #[cfg(feature = "record")]
    imp::start(region, kind);
    #[cfg(not(feature = "record"))]
    tracing::warn!("recording is not built in ({kind:?} of {region:?})");
}

/// Stop the running recording and copy the file (the Stop button or the capture hotkey).
pub fn stop() {
    #[cfg(feature = "record")]
    imp::stop();
}

pub fn is_recording() -> bool {
    #[cfg(feature = "record")]
    return imp::is_recording();
    #[cfg(not(feature = "record"))]
    false
}

/// On quit: finish a running recording so its file is complete.
pub fn shutdown() {
    #[cfg(feature = "record")]
    imp::shutdown();
}
