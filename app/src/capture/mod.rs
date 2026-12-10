//! Region capture (SPEC §3): freeze every display, select a region or window, annotate, then
//! copy, save or record it. The implementation lives behind the `capture` feature.

#[cfg(feature = "capture")]
mod draw;
#[cfg(feature = "capture")]
mod imp;
#[cfg(feature = "capture")]
mod toolbar;

/// The capture hotkey: stops a recording, closes an open capture, or opens a new one.
pub fn toggle() {
    if crate::record::is_recording() {
        crate::record::stop();
        return;
    }
    #[cfg(feature = "capture")]
    imp::toggle();
    #[cfg(not(feature = "capture"))]
    tracing::warn!("capture is not built in");
}

/// On quit: finish a screenshot copy in progress.
pub fn shutdown() {
    #[cfg(feature = "capture")]
    imp::shutdown();
}
