//! MP4 recorder (SPEC §4 "Video recorder"): AVAssetWriter with the hardware HEVC encoder
//! (H.264 High as the fallback), quality-based, keyframes at most every 300 frames, BT.709.
//! Frames keep their real presentation times (variable frame rate: a still screen costs
//! nothing). System audio and the microphone are mixed into one AAC track that starts with the
//! first frame and is written up to the stop time, zeros where nothing was heard.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeMPEG4,
    AVMediaTypeAudio, AVMediaTypeVideo, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCodecTypeHEVC, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoCompressionPropertiesKey, AVVideoEncoderSpecificationKey, AVVideoExpectedSourceFrameRateKey,
    AVVideoHeightKey, AVVideoMaxKeyFrameIntervalKey, AVVideoProfileLevelH264HighAutoLevel, AVVideoProfileLevelKey,
    AVVideoQualityKey, AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey, AVVideoWidthKey,
    AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMFormatDescription, CMSampleBuffer, CMTime};
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString, NSURL};

use super::audio::{self, Mixer, Resampler, SourceStats};
use super::cm;
use super::stream::{Progress, Sink};
use crate::util::ns;

/// Constant-quality setting of the encoder (0..1). Screen content is mostly flat colour and
/// text; 0.6 keeps text sharp at a fraction of the size of a bitrate-based stream.
pub const QUALITY: f64 = 0.6;
pub const FPS: i32 = 30;
pub const KEYFRAME_INTERVAL: i32 = 300;
const AAC_BITRATE: i32 = 192_000;
/// On a still screen the last frame is repeated every second, so the video track stays
/// continuous (players, seeking, the writer's interleaving with the audio).
const REPEAT_AFTER: f64 = 1.0;
/// Largest audio buffer written at once (100 ms).
const AUDIO_CHUNK: i64 = audio::RATE as i64 / 10;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVEncoderBitRateKey: &'static NSString;
}

/// `kAudioFormatMPEG4AAC`.
const AAC: u32 = u32::from_be_bytes(*b"aac ");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// HEVC Main on the hardware encoder.
    Hevc,
    /// H.264 High, constant quality.
    H264,
    /// H.264 High at a bitrate, for encoders without a quality mode.
    H264Bitrate,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Codec::Hevc => "HEVC",
            Codec::H264 => "H.264 High",
            Codec::H264Bitrate => "H.264 High (bitrate)",
        }
    }
}

struct AudioOut {
    input: Retained<AVAssetWriterInput>,
    format: CFRetained<CMFormatDescription>,
    mixer: Mixer,
    resamplers: [Option<Resampler>; 2],
    decoded: Vec<f32>,
    resampled: Vec<f32>,
    mixed: Vec<f32>,
}

struct State {
    writer: Retained<AVAssetWriter>,
    video: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    audio: Option<AudioOut>,
    codec: Codec,
    /// The first frame's time: the start of the session and of the audio timeline.
    start: Option<CMTime>,
    last_pts: Option<f64>,
    last_frame: Option<CFRetained<CVPixelBuffer>>,
    /// Host time each audio source last delivered.
    heard: [Option<f64>; 2],
    /// What each audio source delivered, for the log.
    stats: [SourceStats; 2],
    /// Tap sounds mixed in.
    taps: u32,
    frames: u64,
    dropped: u64,
    failed: bool,
}

// SAFETY: AVAssetWriter and its inputs may be used from any thread, one at a time; all access
// goes through the mutex (and in practice happens on the stream's serial queue). The pixel
// buffer is a thread-safe CoreVideo object.
unsafe impl Send for State {}

pub struct VideoSink {
    path: PathBuf,
    progress: Arc<Progress>,
    state: Mutex<State>,
}

fn key(k: Option<&'static NSString>) -> Result<&'static NSString, String> {
    k.ok_or_else(|| "AVFoundation constant missing".to_string())
}

fn dict(pairs: &[(&NSString, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<&NSString> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<&AnyObject> = pairs.iter().map(|p| p.1).collect();
    NSDictionary::from_slices(&keys, &values)
}

fn error_text(e: Option<Retained<NSError>>) -> String {
    match e {
        Some(e) => format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code()),
        None => "unknown error".to_string(),
    }
}

/// Output settings for the video input.
fn video_settings(w: usize, h: usize, codec: Codec) -> Result<Retained<NSDictionary<NSString, AnyObject>>, String> {
    // SAFETY: reading immutable AVFoundation constants.
    unsafe {
        let quality = NSNumber::new_f64(QUALITY);
        let keyframes = NSNumber::new_i32(KEYFRAME_INTERVAL);
        let fps = NSNumber::new_i32(FPS);
        // Like the Windows encoder's hint: about 1 bit per 10 pixels per frame, 1..30 Mbit/s.
        let bitrate = NSNumber::new_i64(((w * h) as i64 * i64::from(FPS) / 10).clamp(1_000_000, 30_000_000));
        let mut compression: Vec<(&NSString, &AnyObject)> =
            vec![(key(AVVideoMaxKeyFrameIntervalKey)?, &keyframes), (key(AVVideoExpectedSourceFrameRateKey)?, &fps)];
        match codec {
            Codec::Hevc => compression.push((key(AVVideoQualityKey)?, &quality)),
            Codec::H264 => {
                compression.push((key(AVVideoQualityKey)?, &quality));
                compression.push((key(AVVideoProfileLevelKey)?, key(AVVideoProfileLevelH264HighAutoLevel)?));
            }
            Codec::H264Bitrate => {
                compression.push((key(AVVideoAverageBitRateKey)?, &bitrate));
                compression.push((key(AVVideoProfileLevelKey)?, key(AVVideoProfileLevelH264HighAutoLevel)?));
            }
        }
        let compression = dict(&compression);
        let color = dict(&[
            (key(AVVideoColorPrimariesKey)?, key(AVVideoColorPrimaries_ITU_R_709_2)?),
            (key(AVVideoTransferFunctionKey)?, key(AVVideoTransferFunction_ITU_R_709_2)?),
            (key(AVVideoYCbCrMatrixKey)?, key(AVVideoYCbCrMatrix_ITU_R_709_2)?),
        ]);
        // VideoToolbox encoder specification keys (their values are their names).
        let yes = NSNumber::new_bool(true);
        let hw = match codec {
            Codec::Hevc => ns("RequireHardwareAcceleratedVideoEncoder"),
            Codec::H264 | Codec::H264Bitrate => ns("EnableHardwareAcceleratedVideoEncoder"),
        };
        let spec = dict(&[(&hw, &yes)]);
        let codec_type = match codec {
            Codec::Hevc => key(AVVideoCodecTypeHEVC)?,
            Codec::H264 | Codec::H264Bitrate => key(AVVideoCodecTypeH264)?,
        };
        let (width, height) = (NSNumber::new_usize(w), NSNumber::new_usize(h));
        Ok(dict(&[
            (key(AVVideoCodecKey)?, codec_type),
            (key(AVVideoWidthKey)?, &width),
            (key(AVVideoHeightKey)?, &height),
            (key(AVVideoCompressionPropertiesKey)?, &compression),
            (key(AVVideoColorPropertiesKey)?, &color),
            (key(AVVideoEncoderSpecificationKey)?, &spec),
        ]))
    }
}

/// AAC, 48 kHz stereo, 192 kbit/s.
fn audio_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    let (format, rate, channels, bitrate) = (
        NSNumber::new_u32(AAC),
        NSNumber::new_f64(f64::from(audio::RATE)),
        NSNumber::new_i32(audio::CHANNELS as i32),
        NSNumber::new_i32(AAC_BITRATE),
    );
    // SAFETY: reading immutable AVFAudio constants.
    unsafe {
        dict(&[
            (AVFormatIDKey, &format),
            (AVSampleRateKey, &rate),
            (AVNumberOfChannelsKey, &channels),
            (AVEncoderBitRateKey, &bitrate),
        ])
    }
}

fn open(path: &Path, w: usize, h: usize, codec: Codec, with_audio: bool) -> Result<State, String> {
    // SAFETY: documented AVFoundation calls with fully specified settings; inputs are added
    // before writing starts.
    unsafe {
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, key(AVFileTypeMPEG4)?)
            .map_err(|e| error_text(Some(e)))?;
        let settings = video_settings(w, h, codec)?;
        let media = key(AVMediaTypeVideo)?;
        if !writer.canApplyOutputSettings_forMediaType(Some(&settings), media) {
            return Err("output settings not supported".into());
        }
        let video = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&settings));
        video.setExpectsMediaDataInRealTime(true);
        video.setMediaTimeScale(600);
        if !writer.canAddInput(&video) {
            return Err("cannot add the video input".into());
        }
        writer.addInput(&video);
        let adaptor =
            AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &video, None,
            );
        let audio = if with_audio { open_audio(&writer) } else { None };
        if !writer.startWriting() {
            return Err(error_text(writer.error()));
        }
        Ok(State {
            writer,
            video,
            adaptor,
            audio,
            codec,
            start: None,
            last_pts: None,
            last_frame: None,
            heard: [None, None],
            stats: Default::default(),
            taps: 0,
            frames: 0,
            dropped: 0,
            failed: false,
        })
    }
}

fn open_audio(writer: &AVAssetWriter) -> Option<AudioOut> {
    let format = cm::stereo_format()?;
    let settings = audio_settings();
    // SAFETY: documented AVFoundation calls with fully specified AAC settings.
    unsafe {
        let media = AVMediaTypeAudio?;
        if !writer.canApplyOutputSettings_forMediaType(Some(&settings), media) {
            tracing::warn!("recording: AAC settings not supported, recording without sound");
            return None;
        }
        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&settings));
        input.setExpectsMediaDataInRealTime(true);
        if !writer.canAddInput(&input) {
            tracing::warn!("recording: cannot add the audio input, recording without sound");
            return None;
        }
        writer.addInput(&input);
        Some(AudioOut {
            input,
            format,
            mixer: Mixer::new(),
            resamplers: [None, None],
            decoded: Vec::new(),
            resampled: Vec::new(),
            mixed: Vec::new(),
        })
    }
}

impl VideoSink {
    /// Create the file and the encoder: HEVC, else H.264. `with_audio`: an AAC track.
    pub fn new(
        path: &Path,
        width: usize,
        height: usize,
        with_audio: bool,
        progress: Arc<Progress>,
    ) -> Result<VideoSink, String> {
        let mut last = String::new();
        for codec in [Codec::Hevc, Codec::H264, Codec::H264Bitrate] {
            match open(path, width, height, codec, with_audio) {
                Ok(state) => {
                    tracing::info!(
                        "recording video: {}, {width}x{height} px, quality {QUALITY}, audio {}, {}",
                        codec.name(),
                        state.audio.is_some(),
                        path.display()
                    );
                    return Ok(VideoSink { path: path.to_path_buf(), progress, state: Mutex::new(state) });
                }
                Err(e) => {
                    tracing::warn!("recording: {} encoder unavailable: {e}", codec.name());
                    let _ = std::fs::remove_file(path);
                    last = e;
                }
            }
        }
        Err(format!("no video encoder: {last}"))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub fn codec(&self) -> Codec {
        self.lock().codec
    }

    /// The last recorded frame, scaled to fit `max_w`×`max_h` pixels (the stop preview).
    pub fn last_frame(&self, max_w: f64, max_h: f64) -> Option<CFRetained<CGImage>> {
        let pixels = self.lock().last_frame.clone()?;
        cm::preview(&pixels, max_w, max_h)
    }

    /// The pointer stick played a tap: mix the same samples (interleaved stereo at 48 kHz) into
    /// the audio at the current host time (SPEC §5 "Tap sound").
    pub fn tap(&self, samples: &[f32]) {
        let mut st = self.lock();
        if !st.failed {
            st.take_tap(samples, cm::now());
        }
    }
}

impl State {
    /// Append `pixels` at `pts` (host seconds `t`). False if the writer failed.
    fn append(&mut self, pixels: &CVPixelBuffer, pts: CMTime, t: f64) -> bool {
        // SAFETY: a valid input.
        if !unsafe { self.video.isReadyForMoreMediaData() } {
            self.dropped += 1;
            tracing::debug!("recording: video frame dropped (encoder busy)");
            return true;
        }
        // SAFETY: a BGRA pixel buffer at a time after the previous one.
        if !unsafe { self.adaptor.appendPixelBuffer_withPresentationTime(pixels, pts) } {
            // SAFETY: a valid writer.
            let e = unsafe { self.writer.error() };
            tracing::error!("recording: cannot write video: {}", error_text(e));
            self.failed = true;
            return false;
        }
        self.frames += 1;
        self.last_pts = Some(t);
        true
    }

    /// Repeat the last frame when the screen has been still for a while. Real frames arrive
    /// within a few ms of being shown, so none can be older than the repeated one.
    fn repeat_still(&mut self, now: f64) {
        let (Some(last), Some(pixels)) = (self.last_pts, self.last_frame.clone()) else { return };
        if now - last > REPEAT_AFTER + 0.1 {
            let t = last + REPEAT_AFTER;
            self.append(&pixels, cm::time_at(t), t);
        }
    }

    /// Mix and write the audio that is due at host time `now`.
    fn pump_live(&mut self, now: f64) {
        let (Some(start), Some(a)) = (self.start, self.audio.as_ref()) else { return };
        let sources = [audio::SYSTEM, audio::MIC].map(|s| (self.heard[s], a.mixer.end(s)));
        let target = audio::horizon(now, cm::seconds(start), &sources);
        self.pump_to(target);
    }

    /// Mix and write audio up to host time `until`.
    fn pump(&mut self, until: f64) {
        let Some(start) = self.start else { return };
        self.pump_to(((until - cm::seconds(start)) * f64::from(audio::RATE)).floor() as i64);
    }

    /// Mix and write audio up to timeline frame `target`.
    fn pump_to(&mut self, target: i64) {
        let (Some(start), Some(a)) = (self.start, self.audio.as_mut()) else { return };
        while a.mixer.emitted() < target {
            // SAFETY: a valid input.
            if !unsafe { a.input.isReadyForMoreMediaData() } {
                tracing::debug!("recording: audio input busy");
                break;
            }
            let at = a.mixer.emitted();
            let n = (target - at).min(AUDIO_CHUNK) as usize;
            a.mixer.mix(n, &mut a.mixed);
            let Some(sb) = cm::audio_buffer(&a.format, cm::offset(start, at), &a.mixed) else {
                tracing::warn!("recording: cannot build an audio sample buffer");
                continue;
            };
            // SAFETY: an LPCM sample buffer in the format the input was set up for.
            if !unsafe { a.input.appendSampleBuffer(&sb) } {
                // SAFETY: a valid writer.
                let e = unsafe { self.writer.error() };
                tracing::error!("recording: cannot write audio: {}", error_text(e));
                self.failed = true;
                return;
            }
        }
    }

    fn take_audio(&mut self, sb: &CMSampleBuffer, src: usize) {
        let Some(start) = self.start else { return }; // before the first frame
        let Some(a) = self.audio.as_mut() else { return };
        let Some(stats) = self.stats.get_mut(src) else { return };
        let now = cm::now();
        self.heard[src] = Some(now);
        stats.buffers += 1;
        a.decoded.clear();
        let fmt = match cm::read_audio(sb, &mut a.decoded) {
            Ok(fmt) => fmt,
            Err(e) => {
                if stats.unreadable == 0 {
                    tracing::warn!("recording: cannot read {}: {e}", audio::source_name(src));
                }
                stats.unreadable += 1;
                return;
            }
        };
        // SAFETY: a valid sample buffer.
        let pts = cm::seconds(unsafe { sb.presentation_time_stamp() });
        let offset = pts - cm::seconds(start);
        if stats.buffers == stats.unreadable + 1 {
            tracing::info!(
                "recording: first {} buffer: {:?}, {} frames, at {:+.0} ms of the recording, {:.0} ms after its timestamp",
                audio::source_name(src),
                fmt,
                a.decoded.len() / audio::CHANNELS,
                offset * 1000.0,
                (now - pts) * 1000.0
            );
        }
        stats.peak = stats.peak.max(audio::peak(&a.decoded));
        let pos = (offset * f64::from(audio::RATE)).round() as i64;
        let block = if (fmt.rate - f64::from(audio::RATE)).abs() < 0.5 {
            a.resamplers[src] = None;
            &a.decoded
        } else {
            let r = match &mut a.resamplers[src] {
                Some(r) if r.in_rate() == fmt.rate => r,
                slot => slot.insert(Resampler::new(fmt.rate, f64::from(audio::RATE))),
            };
            a.resampled.clear();
            r.process(&a.decoded, &mut a.resampled);
            &a.resampled
        };
        stats.frames += (block.len() / audio::CHANNELS) as i64;
        stats.late += a.mixer.push(src, pos, block);
    }

    /// Mix one of Stash's own sounds (`samples`: interleaved stereo at 48 kHz) in at host time `at`.
    fn take_tap(&mut self, samples: &[f32], at: f64) {
        let Some(start) = self.start else { return }; // before the first frame
        let Some(a) = self.audio.as_mut() else { return };
        let pos = ((at - cm::seconds(start)) * f64::from(audio::RATE)).round() as i64;
        if a.mixer.add(audio::TAPS, pos, samples) > 0 {
            tracing::debug!("recording: part of a tap came too late");
        }
        self.taps += 1;
    }
}

impl Sink for VideoSink {
    fn frame(&self, pixels: CFRetained<CVPixelBuffer>, pts: CMTime) {
        let mut st = self.lock();
        if st.failed {
            return;
        }
        let t = cm::seconds(pts);
        if st.last_pts.is_some_and(|last| t <= last) {
            return;
        }
        if st.start.is_none() {
            // SAFETY: writing has started; the first frame opens the session.
            unsafe { st.writer.startSessionAtSourceTime(pts) };
            st.start = Some(pts);
            self.progress.begin(t);
        }
        if st.append(&pixels, pts, t) {
            st.last_frame = Some(pixels);
        }
    }

    fn audio(&self, sb: &CMSampleBuffer, mic: bool) {
        let mut st = self.lock();
        if st.failed {
            return;
        }
        st.take_audio(sb, if mic { audio::MIC } else { audio::SYSTEM });
        st.pump_live(cm::now());
    }

    fn tick(&self) {
        let mut st = self.lock();
        if !st.failed {
            let now = cm::now();
            st.repeat_still(now);
            st.pump_live(now);
        }
    }

    fn finish(&self, discard: bool) -> Result<PathBuf, String> {
        let result = self.complete(discard);
        if result.is_err() {
            let _ = std::fs::remove_file(&self.path);
        }
        result
    }
}

impl VideoSink {
    fn complete(&self, discard: bool) -> Result<PathBuf, String> {
        let mut st = self.lock();
        tracing::info!("recording video ({}): {} frames written, {} dropped", st.codec.name(), st.frames, st.dropped);
        if st.audio.is_some() {
            tracing::info!(
                "recording audio: {}; {}; {} taps",
                st.stats[audio::SYSTEM].summary(audio::SYSTEM),
                st.stats[audio::MIC].summary(audio::MIC),
                st.taps
            );
        }
        let Some(start) = st.start.filter(|_| !discard && !st.failed) else {
            // SAFETY: a valid writer; cancelling is allowed in any state.
            unsafe { st.writer.cancelWriting() };
            return Err(if discard {
                "cancelled".into()
            } else if st.failed {
                "the encoder failed".into()
            } else {
                "no frames were captured".into()
            });
        };
        let end = self.progress.end().unwrap_or_else(cm::now).max(st.last_pts.unwrap_or(0.0));
        // Write the audio up to the end; the input may need a moment to accept it.
        for _ in 0..200 {
            st.pump(end);
            let done = st.audio.as_ref().is_none_or(|a| {
                a.mixer.emitted() >= ((end - cm::seconds(start)) * f64::from(audio::RATE)).floor() as i64
            });
            if done || st.failed {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (tx, rx) = mpsc::channel();
        let finished = RcBlock::new(move || {
            let _ = tx.send(());
        });
        // SAFETY: valid writer and inputs; the session ends at the stop, so the last frame lasts
        // until then.
        unsafe {
            st.writer.endSessionAtSourceTime(cm::time_at(end));
            st.video.markAsFinished();
            if let Some(a) = &st.audio {
                a.input.markAsFinished();
            }
            st.writer.finishWritingWithCompletionHandler(&finished);
        }
        if rx.recv_timeout(Duration::from_secs(30)).is_err() {
            return Err("the writer did not finish in time".into());
        }
        // SAFETY: a valid writer.
        let (status, error) = unsafe { (st.writer.status(), st.writer.error()) };
        if status != AVAssetWriterStatus::Completed {
            return Err(format!("writing the video failed: {}", error_text(error)));
        }
        Ok(self.path.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::{self, NonNull};

    use objc2_core_video::{CVPixelBufferCreate, kCVPixelFormatType_32BGRA};

    use super::*;

    fn pixel_buffer(w: usize, h: usize, shade: u8) -> CFRetained<CVPixelBuffer> {
        let mut pb: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: plain allocation of a BGRA buffer.
        let status =
            unsafe { CVPixelBufferCreate(None, w, h, kCVPixelFormatType_32BGRA, None, NonNull::from(&mut pb)) };
        assert_eq!(status, 0);
        // SAFETY: a +1 reference from the create call.
        let pb = unsafe { CFRetained::from_raw(NonNull::new(pb).unwrap()) };
        use objc2_core_video::{
            CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
            CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        };
        // SAFETY: lock, fill the whole buffer, unlock.
        unsafe {
            CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags::empty());
            let base = CVPixelBufferGetBaseAddress(&pb) as *mut u8;
            let stride = CVPixelBufferGetBytesPerRow(&pb);
            for y in 0..h {
                for x in 0..w {
                    let p = base.add(y * stride + x * 4);
                    *p = shade;
                    *p.add(1) = (x * 255 / w) as u8;
                    *p.add(2) = (y * 255 / h) as u8;
                    *p.add(3) = 255;
                }
            }
            CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags::empty());
        }
        pb
    }

    /// The test feeds faster than real time: give the encoder time, as 30 fps would.
    fn wait_ready(sink: &VideoSink) {
        for _ in 0..200 {
            // SAFETY: a valid input.
            if unsafe { sink.lock().video.isReadyForMoreMediaData() } {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Encodes synthetic frames and a sine tone through the real writer (no screen, no audio
    /// devices): checks that the HEVC settings are accepted and the file completes.
    #[test]
    fn writes_an_mp4_with_video_and_audio() {
        let path = std::env::temp_dir().join(format!("stash-video-test-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let progress = Arc::new(Progress::default());
        let sink = VideoSink::new(&path, 320, 240, true, progress.clone()).expect("writer");
        assert_eq!(sink.codec(), Codec::Hevc);
        // In the future of the host clock, so the real-time audio pump stays out of the way.
        let t0 = cm::now() + 1000.0;
        for i in 0..45 {
            let pb = pixel_buffer(320, 240, (i * 5) as u8);
            wait_ready(&sink);
            sink.frame(pb, cm::time_at(t0 + f64::from(i) / 30.0));
        }
        // 1.5 s of a 440 Hz tone on system audio, in 10 ms buffers; the mic only for 0.5 s.
        let fmt = cm::stereo_format().unwrap();
        for k in 0..150 {
            let samples: Vec<f32> = (0..480)
                .flat_map(|n| {
                    let t = (k * 480 + n) as f32 / 48000.0;
                    let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.3;
                    [s, s]
                })
                .collect();
            let at = t0 + f64::from(k) * 0.01;
            let sb = cm::audio_buffer(&fmt, cm::time_at(at), &samples).unwrap();
            sink.audio(&sb, false);
            if k < 50 {
                sink.audio(&sb, true);
            }
        }
        {
            let mut st = sink.lock();
            assert_eq!(st.audio.as_ref().unwrap().decoded.len(), 960, "the last buffer was read back");
            let sys = &st.stats[audio::SYSTEM];
            assert_eq!((sys.buffers, sys.unreadable, sys.frames, sys.late), (150, 0, 72_000, 0));
            assert!((sys.peak - 0.3).abs() < 1e-3, "{}", sys.peak);
            assert_eq!((st.stats[audio::MIC].buffers, st.stats[audio::MIC].frames), (50, 24_000));
            // Two taps, mixed in rather than captured.
            st.take_tap(&[0.5; 960], t0 + 0.25);
            st.take_tap(&[0.5; 960], t0 + 0.75);
            assert_eq!(st.taps, 2);
            st.pump(t0 + 1.0);
            let emitted = st.audio.as_ref().unwrap().mixer.emitted();
            assert!(emitted > 0 && emitted <= 48000, "{emitted}");
        }
        {
            // A still screen: the last frame (at 44/30 s) is repeated one second later.
            wait_ready(&sink);
            let mut st = sink.lock();
            assert_eq!((st.frames, st.dropped), (45, 0));
            let frames = st.frames;
            st.repeat_still(t0 + 1.5);
            assert_eq!(st.frames, frames);
            st.repeat_still(t0 + 44.0 / 30.0 + 1.2);
            assert_eq!(st.frames, frames + 1);
            assert!((st.last_pts.unwrap() - (t0 + 44.0 / 30.0 + 1.0)).abs() < 1e-6);
        }
        let preview = sink.last_frame(128.0, 88.0).expect("preview");
        assert_eq!(crate::img::size(&preview), (117, 88));
        progress.end_at(t0 + 3.0);
        let out = sink.finish(false).expect("finished");
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.len() > 2000, "{} bytes", bytes.len());
        let has = |tag: &[u8]| bytes.windows(tag.len()).any(|w| w == tag);
        assert!(has(b"ftyp") && has(b"moov"), "an MP4");
        assert!(has(b"hvc1"), "HEVC tagged for QuickTime and browsers");
        assert!(has(b"mp4a"), "an AAC track");
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn a_recording_without_frames_fails_and_leaves_no_file() {
        let path = std::env::temp_dir().join(format!("stash-video-empty-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let sink = VideoSink::new(&path, 64, 64, false, Arc::new(Progress::default())).expect("writer");
        assert!(sink.finish(false).is_err());
        assert!(!path.exists());
    }
}
