//! CoreMedia / CoreVideo glue: reading and building audio sample buffers, pixel buffer access,
//! host time. The audio functions are declared by hand because the bindings gate them behind
//! the `objc2-core-audio-types` feature, which this app does not enable.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGInterpolationQuality,
};
use objc2_core_media::{CMBlockBuffer, CMClock, CMFormatDescription, CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};

use super::audio::{self, PcmFormat, SampleKind};
use crate::img;
use crate::util::rect;

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Asbd {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

/// `AudioBuffer`.
#[repr(C)]
struct AudioBuffer {
    channels: u32,
    size: u32,
    data: *mut c_void,
}

const MAX_BUFFERS: usize = 8;

/// `AudioBufferList` with room for [`MAX_BUFFERS`] buffers.
#[repr(C)]
struct BufferList {
    count: u32,
    buffers: [AudioBuffer; MAX_BUFFERS],
}

const LPCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLAG_FLOAT: u32 = 1 << 0;
const FLAG_BIG_ENDIAN: u32 = 1 << 1;
const FLAG_SIGNED_INT: u32 = 1 << 2;
const FLAG_PACKED: u32 = 1 << 3;
const FLAG_NON_INTERLEAVED: u32 = 1 << 5;
/// `kCMBlockBufferAssureMemoryNowFlag`.
const ASSURE_MEMORY_NOW: u32 = 1 << 0;

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C-unwind" {
    fn CMAudioFormatDescriptionGetStreamBasicDescription(desc: &CMFormatDescription) -> *const Asbd;
    fn CMAudioFormatDescriptionCreate(
        allocator: *const c_void,
        asbd: *const Asbd,
        layout_size: usize,
        layout: *const c_void,
        magic_cookie_size: usize,
        magic_cookie: *const c_void,
        extensions: *const c_void,
        out: *mut *mut CMFormatDescription,
    ) -> i32;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sbuf: &CMSampleBuffer,
        size_needed: *mut usize,
        list: *mut BufferList,
        list_size: usize,
        structure_allocator: *const c_void,
        block_allocator: *const c_void,
        flags: u32,
        block_out: *mut *mut CMBlockBuffer,
    ) -> i32;
    fn CMAudioSampleBufferCreateReadyWithPacketDescriptions(
        allocator: *const c_void,
        data: &CMBlockBuffer,
        format: &CMFormatDescription,
        num_samples: isize,
        pts: CMTime,
        packet_descriptions: *const c_void,
        out: *mut *mut CMSampleBuffer,
    ) -> i32;
}

/// Seconds on the host clock, the clock ScreenCaptureKit stamps its samples with.
pub fn now() -> f64 {
    // SAFETY: plain CoreMedia calls without pointers.
    unsafe { CMClock::host_time_clock().time().seconds() }
}

pub fn seconds(t: CMTime) -> f64 {
    // SAFETY: plain value conversion.
    unsafe { t.seconds() }
}

pub fn time_at(seconds: f64) -> CMTime {
    // SAFETY: plain value conversion.
    unsafe { CMTime::with_seconds(seconds, 1_000_000_000) }
}

/// `base` + `frames` at the audio rate.
pub fn offset(base: CMTime, frames: i64) -> CMTime {
    // SAFETY: plain value arithmetic.
    unsafe { base.add(CMTime::new(frames, audio::RATE as i32)) }
}

fn pcm_format(a: &Asbd) -> Option<PcmFormat> {
    if a.format_id != LPCM || a.format_flags & FLAG_BIG_ENDIAN != 0 || a.channels_per_frame == 0 {
        return None;
    }
    let sample = if a.format_flags & FLAG_FLOAT != 0 && a.bits_per_channel == 32 {
        SampleKind::F32
    } else if a.format_flags & FLAG_SIGNED_INT != 0 && a.bits_per_channel == 16 {
        SampleKind::I16
    } else if a.format_flags & FLAG_SIGNED_INT != 0 && a.bits_per_channel == 32 {
        SampleKind::I32
    } else {
        return None;
    };
    Some(PcmFormat {
        rate: a.sample_rate,
        channels: a.channels_per_frame as usize,
        sample,
        interleaved: a.format_flags & FLAG_NON_INTERLEAVED == 0,
    })
}

fn fourcc(v: u32) -> String {
    v.to_be_bytes().iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' }).collect()
}

/// Append the PCM frames of an audio sample buffer to `out` as interleaved stereo float.
/// Returns the buffer's format, or why it cannot be read.
pub fn read_audio(sb: &CMSampleBuffer, out: &mut Vec<f32>) -> Result<PcmFormat, String> {
    // SAFETY: a valid sample buffer; the description pointer lives as long as `desc`.
    let desc = unsafe { sb.format_description() }.ok_or("no format description")?;
    let asbd = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&desc).as_ref() }
        .copied()
        .ok_or("not an audio format description")?;
    let fmt = pcm_format(&asbd).ok_or_else(|| {
        format!(
            "unsupported format '{}', flags {:#x}, {} bits, {} channels",
            fourcc(asbd.format_id),
            asbd.format_flags,
            asbd.bits_per_channel,
            asbd.channels_per_frame
        )
    })?;
    // The list size must be exactly what CoreMedia needs (more is refused as well).
    let mut need = 0usize;
    // SAFETY: a size query (no list, no block buffer).
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sb,
            &mut need,
            ptr::null_mut(),
            0,
            ptr::null(),
            ptr::null(),
            0,
            ptr::null_mut(),
        )
    };
    if status != 0 || need == 0 || need > size_of::<BufferList>() {
        return Err(format!("buffer list size query failed ({status}, {need} bytes)"));
    }
    // SAFETY: zero is a valid bit pattern for the list (null data pointers).
    let mut list: BufferList = unsafe { std::mem::zeroed() };
    let mut block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: `list` has room for `need` bytes; the block buffer that keeps the data alive comes
    // back retained and is released below.
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sb,
            ptr::null_mut(),
            &mut list,
            need,
            ptr::null(),
            ptr::null(),
            0,
            &mut block,
        )
    };
    // SAFETY: a +1 reference from the call above (or null).
    let _block = NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) });
    if status != 0 {
        return Err(format!("cannot get the audio buffer list ({status})"));
    }
    let n = (list.count as usize).min(MAX_BUFFERS);
    let mut slices: [&[u8]; MAX_BUFFERS] = [&[]; MAX_BUFFERS];
    for (slot, b) in slices.iter_mut().zip(&list.buffers[..n]) {
        if !b.data.is_null() {
            // SAFETY: CoreMedia filled in `size` readable bytes at `data`, kept alive by `_block`.
            *slot = unsafe { std::slice::from_raw_parts(b.data as *const u8, b.size as usize) };
        }
    }
    audio::to_stereo(&fmt, &slices[..n], out);
    Ok(fmt)
}

/// Format of the mixed audio: 48 kHz interleaved stereo float.
pub fn stereo_format() -> Option<CFRetained<CMFormatDescription>> {
    let asbd = Asbd {
        sample_rate: f64::from(audio::RATE),
        format_id: LPCM,
        format_flags: FLAG_FLOAT | FLAG_PACKED,
        bytes_per_packet: 8,
        frames_per_packet: 1,
        bytes_per_frame: 8,
        channels_per_frame: 2,
        bits_per_channel: 32,
        reserved: 0,
    };
    let mut out: *mut CMFormatDescription = ptr::null_mut();
    // SAFETY: a complete ASBD, no layout, cookie or extensions.
    let status = unsafe {
        CMAudioFormatDescriptionCreate(ptr::null(), &asbd, 0, ptr::null(), 0, ptr::null(), ptr::null(), &mut out)
    };
    if status != 0 {
        return None;
    }
    // SAFETY: a +1 reference from the create call.
    NonNull::new(out).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// A ready audio sample buffer holding a copy of `samples` (interleaved stereo float).
pub fn audio_buffer(format: &CMFormatDescription, pts: CMTime, samples: &[f32]) -> Option<CFRetained<CMSampleBuffer>> {
    let frames = samples.len() / audio::CHANNELS;
    let bytes = frames * audio::CHANNELS * size_of::<f32>();
    if bytes == 0 {
        return None;
    }
    let mut block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: the block buffer allocates `bytes` itself (no memory block passed in).
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            bytes,
            None,
            ptr::null(),
            0,
            bytes,
            ASSURE_MEMORY_NOW,
            NonNull::from(&mut block),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: a +1 reference from the create call.
    let block = unsafe { CFRetained::from_raw(NonNull::new(block)?) };
    let src = NonNull::new(samples.as_ptr() as *mut c_void)?;
    // SAFETY: `src` holds `bytes` readable bytes and the block holds `bytes` bytes.
    if unsafe { CMBlockBuffer::replace_data_bytes(src, &block, 0, bytes) } != 0 {
        return None;
    }
    let mut sb: *mut CMSampleBuffer = ptr::null_mut();
    // SAFETY: constant-size LPCM needs no packet descriptions.
    let status = unsafe {
        CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            ptr::null(),
            &block,
            format,
            frames as isize,
            pts,
            ptr::null(),
            &mut sb,
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: a +1 reference from the create call.
    NonNull::new(sb).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// Run `f(pixels, width, height, bytes_per_row)` on the locked pixels of a BGRA buffer.
pub fn with_bgra<R>(pb: &CVPixelBuffer, f: impl FnOnce(&[u8], usize, usize, usize) -> R) -> Option<R> {
    if CVPixelBufferGetPixelFormatType(pb) != kCVPixelFormatType_32BGRA {
        return None;
    }
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: balanced with the unlock below, same flags.
    if unsafe { CVPixelBufferLockBaseAddress(pb, flags) } != 0 {
        return None;
    }
    let (w, h, stride) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb));
    let base = CVPixelBufferGetBaseAddress(pb);
    let r = if base.is_null() || w == 0 || h == 0 || stride < w * 4 {
        None
    } else {
        // SAFETY: a locked single-plane buffer: `h` rows of `stride` bytes, the last row at least
        // `w`·4 bytes long.
        let px = unsafe { std::slice::from_raw_parts(base as *const u8, stride * (h - 1) + w * 4) };
        Some(f(px, w, h, stride))
    };
    // SAFETY: matches the lock above.
    unsafe { CVPixelBufferUnlockBaseAddress(pb, flags) };
    r
}

/// Copy `src` (`sw`×`sh`, `stride` bytes per row) into `dst` as tight `w`×`h` BGRA rows,
/// cropping or zero-filling where the sizes differ.
pub fn copy_tight(src: &[u8], sw: usize, sh: usize, stride: usize, w: usize, h: usize, dst: &mut Vec<u8>) {
    dst.clear();
    dst.resize(w * h * 4, 0);
    let row = sw.min(w) * 4;
    for y in 0..sh.min(h) {
        let s = y * stride;
        if s + row > src.len() {
            break;
        }
        dst[y * w * 4..y * w * 4 + row].copy_from_slice(&src[s..s + row]);
    }
}

/// A preview of a frame, scaled down to fit `max_w`×`max_h` pixels.
pub fn preview(pb: &CVPixelBuffer, max_w: f64, max_h: f64) -> Option<CFRetained<CGImage>> {
    let full = with_bgra(pb, |px, w, h, stride| {
        let mut tight = Vec::new();
        copy_tight(px, w, h, stride, w, h, &mut tight);
        img::from_bgra(&tight, w, h, w * 4)
    })??;
    let (w, h) = img::size(&full);
    let s = fit(CGSize { width: w as f64, height: h as f64 }, max_w, max_h);
    let (tw, th) = ((s.width.round() as usize).max(1), (s.height.round() as usize).max(1));
    if tw >= w && th >= h {
        return Some(full);
    }
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: CoreGraphics allocates the bitmap itself (null data).
    let ctx = unsafe { CGBitmapContextCreate(ptr::null_mut(), tw, th, 8, 0, Some(&space), img::bgra_info()) }?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::draw_image(Some(&ctx), rect(0.0, 0.0, tw as f64, th as f64), Some(&full));
    CGBitmapContextCreateImage(Some(&ctx))
}

/// `size` scaled down (never up) to fit `max_w`×`max_h`, keeping the aspect ratio.
pub fn fit(size: CGSize, max_w: f64, max_h: f64) -> CGSize {
    if size.width <= 0.0 || size.height <= 0.0 {
        return size;
    }
    let k = (max_w / size.width).min(max_h / size.height).min(1.0);
    CGSize { width: size.width * k, height: size.height * k }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_core_audio() {
        assert_eq!(size_of::<Asbd>(), 40);
        assert_eq!(size_of::<AudioBuffer>(), 16);
        assert_eq!(std::mem::offset_of!(BufferList, buffers), 8);
    }

    #[test]
    fn reads_the_pcm_formats_screen_capture_kit_uses() {
        let mut a = Asbd {
            sample_rate: 48000.0,
            format_id: LPCM,
            format_flags: FLAG_FLOAT | FLAG_PACKED | FLAG_NON_INTERLEAVED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: 2,
            bits_per_channel: 32,
            reserved: 0,
        };
        let f = pcm_format(&a).unwrap();
        assert_eq!((f.channels, f.sample, f.interleaved), (2, SampleKind::F32, false));
        a.format_flags = FLAG_SIGNED_INT | FLAG_PACKED;
        a.bits_per_channel = 16;
        a.channels_per_frame = 1;
        let f = pcm_format(&a).unwrap();
        assert_eq!((f.channels, f.sample, f.interleaved), (1, SampleKind::I16, true));
        a.format_flags |= FLAG_BIG_ENDIAN;
        assert!(pcm_format(&a).is_none());
        a.format_flags = FLAG_SIGNED_INT;
        a.bits_per_channel = 24;
        assert!(pcm_format(&a).is_none());
        a.format_id = u32::from_be_bytes(*b"aac ");
        assert!(pcm_format(&a).is_none());
    }

    #[test]
    fn tight_copy_crops_and_pads() {
        // 3×2 source with 16-byte rows, into 2×3.
        let src: Vec<u8> = (0..32).collect();
        let mut dst = vec![7u8; 3];
        copy_tight(&src, 3, 2, 16, 2, 3, &mut dst);
        assert_eq!(dst.len(), 24);
        assert_eq!(&dst[..8], &src[..8]);
        assert_eq!(&dst[8..16], &src[16..24]);
        assert_eq!(&dst[16..], &[0; 8]);
    }

    #[test]
    fn fit_only_shrinks() {
        let s = fit(CGSize { width: 1000.0, height: 500.0 }, 128.0, 88.0);
        assert_eq!((s.width, s.height), (128.0, 64.0));
        let s = fit(CGSize { width: 100.0, height: 50.0 }, 128.0, 88.0);
        assert_eq!((s.width, s.height), (100.0, 50.0));
    }

    #[test]
    fn audio_sample_buffers_round_trip() {
        let fmt = stereo_format().expect("format");
        let samples: Vec<f32> = (0..960).map(|i| (i as f32 / 960.0) - 0.5).collect();
        let sb = audio_buffer(&fmt, time_at(12.5), &samples).expect("sample buffer");
        // SAFETY: a valid sample buffer.
        assert_eq!(unsafe { sb.num_samples() }, 480);
        assert!((seconds(unsafe { sb.presentation_time_stamp() }) - 12.5).abs() < 1e-9);
        let mut back = Vec::new();
        let fmt = read_audio(&sb, &mut back).expect("readable");
        assert_eq!((fmt.rate, fmt.channels, fmt.sample, fmt.interleaved), (48000.0, 2, SampleKind::F32, true));
        assert_eq!(back, samples);
        let t = offset(time_at(1.0), 24000);
        assert!((seconds(t) - 1.5).abs() < 1e-9);
    }
}
