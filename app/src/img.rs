//! Image helpers on ImageIO and CoreGraphics (thread-safe: CGImage is immutable).

use std::ffi::c_void;
use std::path::Path;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CFURL, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageByteOrderInfo,
    CGImageAlphaInfo,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};

use crate::util::rect;

/// A CGImage that may cross threads (CGImage is immutable and documented thread-safe).
pub struct SendImage(pub CFRetained<CGImage>);
// SAFETY: CGImage is an immutable CoreFoundation object; Apple documents it as thread-safe.
unsafe impl Send for SendImage {}

/// BGRA, premultiplied, little-endian 32-bit: the native layout on Apple silicon.
pub fn bgra_info() -> u32 {
    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0
}

pub fn size(image: &CGImage) -> (usize, usize) {
    (CGImage::width(Some(image)), CGImage::height(Some(image)))
}

/// Decode PNG, TIFF, JPEG, ... bytes.
pub fn decode(bytes: &[u8]) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(bytes);
    // SAFETY: no options dictionary.
    unsafe { CGImageSource::with_data(&data, None)?.image_at_index(0, None) }
}

/// Pixels as top-down BGRA rows (stride = 4·width).
pub fn bgra(image: &CGImage) -> Option<(Vec<u8>, usize, usize)> {
    let (w, h) = size(image);
    if w == 0 || h == 0 {
        return None;
    }
    let mut buf = vec![0u8; w * h * 4];
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: `buf` holds w·h·4 bytes and outlives the context.
    let ctx = unsafe {
        CGBitmapContextCreate(buf.as_mut_ptr().cast::<c_void>(), w, h, 8, w * 4, Some(&space), bgra_info())
    }?;
    CGContext::draw_image(Some(&ctx), rect(0.0, 0.0, w as f64, h as f64), Some(image));
    drop(ctx);
    Some((buf, w, h))
}

/// A CGImage over a copy of top-down BGRA pixels.
pub fn from_bgra(pixels: &[u8], w: usize, h: usize, stride: usize) -> Option<CFRetained<CGImage>> {
    let space = CGColorSpace::new_device_rgb()?;
    let mut buf = pixels.to_vec();
    // SAFETY: `buf` holds h·stride bytes and lives until the image has been copied out of it.
    let ctx = unsafe {
        CGBitmapContextCreate(buf.as_mut_ptr().cast::<c_void>(), w, h, 8, stride, Some(&space), bgra_info())
    }?;
    CGBitmapContextCreateImage(Some(&ctx))
}

fn encode(image: &CGImage, uti: &str, props: Option<&CFDictionary>) -> Option<Vec<u8>> {
    let data = CFMutableData::new(None, 0)?;
    let uti = CFString::from_str(uti);
    // SAFETY: one image into a fresh destination; props is a CFString→CFType dictionary.
    unsafe {
        let dest = CGImageDestination::with_data(&data, &uti, 1, None)?;
        dest.add_image(image, props);
        if !dest.finalize() {
            return None;
        }
    }
    let data: &CFData = &data;
    Some(data.to_vec())
}

pub fn png(image: &CGImage) -> Option<Vec<u8>> {
    encode(image, "public.png", None)
}

pub fn jpeg(image: &CGImage, quality: f64) -> Option<Vec<u8>> {
    let q = CFNumber::new_f64(quality);
    // SAFETY: reading an immutable ImageIO constant.
    let key: &CFString = unsafe { kCGImageDestinationLossyCompressionQuality };
    let props = CFDictionary::<CFString, CFType>::from_slices(&[key], &[q.as_ref()]);
    encode(image, "public.jpeg", Some(props.as_ref()))
}

/// Decode `path` scaled down to fit `max_w`×`max_h` pixels (never up), honouring EXIF rotation.
pub fn thumbnail(path: &Path, max_w: f64, max_h: f64) -> Option<CFRetained<CGImage>> {
    let url = CFURL::from_file_path(path)?;
    // SAFETY: no options dictionary.
    let src = unsafe { CGImageSource::with_url(&url, None) }?;
    // ImageIO bounds the longer side; a tall image comes out up to max_w high, which the
    // row scales down when drawing (still at most max_w² pixels in memory).
    let n = CFNumber::new_f64(max_w.max(max_h));
    // SAFETY: reading immutable ImageIO constants.
    let (k_always, k_max, k_transform): (&CFString, &CFString, &CFString) = unsafe {
        (
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceCreateThumbnailWithTransform,
        )
    };
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let opts = CFDictionary::<CFString, CFType>::from_slices(&[k_always, k_max, k_transform], &[yes, n.as_ref(), yes]);
    // SAFETY: documented thumbnail option keys with CFBoolean/CFNumber values.
    unsafe { src.thumbnail_at_index(0, Some(opts.as_ref())) }
}

/// An NSImage for drawing, sized in points (`scale` pixels per point).
pub fn nsimage(image: &CGImage, scale: f64) -> Retained<NSImage> {
    let (w, h) = size(image);
    let s = CGSize { width: w as f64 / scale, height: h as f64 / scale };
    NSImage::initWithCGImage_size(NSImage::alloc(), image, s)
}
