//! Windows fallback decoder: Media Foundation's source reader decodes the
//! codecs the in-process H.264 player cannot (HEVC from iPhones, AV1 where
//! Windows ships a decoder, other containers), converting to RGB32 and
//! resizing in the reader's video processor. Frames stream to the same
//! player the H.264 path feeds, so the controls are identical. The sound
//! still comes from the AAC track `super` reads; a container that is not
//! MP4 plays silently here.

use std::path::Path;
use std::sync::Once;
use std::time::Duration;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, HSTRING};

/// Decodes `path` from `from`, calling `length` once with the movie's
/// length and `frame` for each picture at its presentation time, scaled so
/// its longest side is at most `side`. `frame` returning false stops the
/// decode early (nobody is listening) and is not an error. Errors name why
/// Windows could not decode the file either.
pub fn decode(
    path: &Path,
    from: Duration,
    side: u32,
    length: &mut dyn FnMut(Duration),
    frame: &mut dyn FnMut(Duration, egui::ColorImage) -> bool,
) -> Result<(), String> {
    // COM and Media Foundation start once for the process and are never
    // shut down: decoder threads come and go, and both are reference
    // counted, so leaving them up is the safe side.
    // COM is per-thread: every decoder thread must initialise its own
    // apartment, or Media Foundation calls on later threads fail and the
    // video falls through to the system player. MFStartup is process-wide.
    // SAFETY: plain platform initialisation on this thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    static STARTED: Once = Once::new();
    let mut start_error = None;
    STARTED.call_once(|| {
        // SAFETY: plain platform initialisation; a failure is reported.
        unsafe {
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                start_error = Some(error.to_string());
            }
        }
    });
    if let Some(error) = start_error {
        return Err(format!("Media Foundation did not start: {error}"));
    }
    // SAFETY: every call inside is a Media Foundation interface call on
    // objects it owns; buffers are locked only while copied.
    unsafe { decode_inner(path, from, side, length, frame) }
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn decode_inner(
    path: &Path,
    from: Duration,
    side: u32,
    length: &mut dyn FnMut(Duration),
    frame: &mut dyn FnMut(Duration, egui::ColorImage) -> bool,
) -> Result<(), String> {
    let reader = open_reader(path)?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    reader
        .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
        .map_err(|error| error.to_string())?;
    reader
        .SetStreamSelection(stream, true)
        .map_err(|error| error.to_string())?;

    // The native size decides the scaled size the processor is asked for.
    let native = reader
        .GetNativeMediaType(stream, 0)
        .map_err(|error| error.to_string())?;
    let (width, height) = frame_size(&native).ok_or("the video has no frame size")?;
    let (out_width, out_height) = super::fitted(width, height, side);

    // Ask for RGB32 scaled, then RGB32 native, then the formats HEVC/AV1
    // decoders commonly offer (NV12, YUY2): some refuse RGB32 outright,
    // and refusing here used to hand the video to the system player.
    let mut last_error = String::new();
    let mut accepted = false;
    for (subtype, sized) in [
        (&MFVideoFormat_RGB32, true),
        (&MFVideoFormat_RGB32, false),
        (&MFVideoFormat_ARGB32, false),
        (&MFVideoFormat_NV12, false),
        (&MFVideoFormat_YUY2, false),
    ] {
        let want = MFCreateMediaType().map_err(|error| error.to_string())?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|error| error.to_string())?;
        want.SetGUID(&MF_MT_SUBTYPE, subtype)
            .map_err(|error| error.to_string())?;
        if sized {
            want.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(out_width) << 32) | u64::from(out_height),
            )
            .map_err(|error| error.to_string())?;
        }
        match reader.SetCurrentMediaType(stream, None, &want) {
            Ok(()) => {
                accepted = true;
                break;
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    if !accepted {
        return Err(format!("Windows cannot convert this video: {last_error}"));
    }

    if let Some(total) = presentation_duration(&reader) {
        length(total);
    }
    if !from.is_zero() {
        // Seeking lands on a keyframe at or before the target; frames
        // before `from` are dropped in the loop, keeping the last one as
        // the picture showing at `from`.
        let position = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(
            (from.as_nanos() / 100) as i64,
        );
        let _ = reader.SetCurrentPosition(&GUID::zeroed(), &position);
    }

    let mut held: Option<egui::ColorImage> = None;
    let mut sent = 0usize;
    loop {
        let mut flags = 0u32;
        let mut time = 0i64;
        let mut sample = None;
        reader
            .ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )
            .map_err(|error| error.to_string())?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err("the Windows decoder stopped".to_owned());
        }
        if let Some(sample) = sample {
            let at = Duration::from_nanos(time.max(0) as u64 * 100);
            if let Some(image) = picture(&reader, stream, &sample, side) {
                if at < from {
                    if at + super::FRAME >= from {
                        held = Some(image);
                    }
                } else {
                    if let Some(image) = held.take()
                        && at > from
                    {
                        sent += 1;
                        if !frame(from, image) {
                            return Ok(());
                        }
                    }
                    sent += 1;
                    if !frame(at, image) {
                        return Ok(());
                    }
                }
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
    }
    if sent == 0 {
        if let Some(image) = held.take() {
            if !frame(from, image) {
                return Ok(());
            }
            return Ok(());
        }
        return Err("Windows decoded no frames".to_owned());
    }
    Ok(())
}

/// A source reader with the video processor enabled, so it converts to
/// RGB32 and resizes. Advanced processing (Windows 8+) resizes; plain
/// processing only converts, and the frames are scaled here instead.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn open_reader(path: &Path) -> Result<IMFSourceReader, String> {
    for attribute in [
        &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
        &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    ] {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1).map_err(|error| error.to_string())?;
        let attributes = attributes.ok_or("no reader attributes")?;
        attributes
            .SetUINT32(attribute, 1)
            .map_err(|error| error.to_string())?;
        match MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes) {
            Ok(reader) => return Ok(reader),
            Err(_) => continue,
        }
    }
    MFCreateSourceReaderFromURL(&HSTRING::from(path), None)
        .map_err(|error| format!("Windows cannot open this video: {error}"))
}

/// The packed frame size of a media type, as (width, height).
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn frame_size(media_type: &IMFMediaType) -> Option<(u32, u32)> {
    let packed = media_type.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
    let (width, height) = ((packed >> 32) as u32, packed as u32);
    (width > 0 && height > 0).then_some((width, height))
}

/// The presentation's length, when the container names one.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn presentation_duration(reader: &IMFSourceReader) -> Option<Duration> {
    let value = reader
        .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
        .ok()?;
    let ticks = u64::try_from(&value).ok()?;
    Some(Duration::from_nanos(ticks * 100))
}

/// One decoded sample as an RGBA picture no larger than `side` on its
/// longest side. RGB32 is blue, green, red and an unused byte in memory,
/// and a negative stride means the rows run bottom-up.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn picture(
    reader: &IMFSourceReader,
    stream: u32,
    sample: &IMFSample,
    side: u32,
) -> Option<egui::ColorImage> {
    let current = reader.GetCurrentMediaType(stream).ok()?;
    let (width, height) = frame_size(&current)?;
    let subtype = current.GetGUID(&MF_MT_SUBTYPE).ok()?;
    let default_stride = if subtype == MFVideoFormat_NV12 {
        width as i32
    } else if subtype == MFVideoFormat_YUY2 {
        width as i32 * 2
    } else {
        width as i32 * 4
    };
    let stride = current
        .GetUINT32(&MF_MT_DEFAULT_STRIDE)
        .map(|stride| stride as i32)
        .unwrap_or(default_stride);
    let buffer = sample.ConvertToContiguousBuffer().ok()?;
    let mut data = std::ptr::null_mut();
    let mut len = 0u32;
    buffer.Lock(&mut data, None, Some(&mut len)).ok()?;
    let bytes = std::slice::from_raw_parts(data, len as usize);
    let image = if subtype == MFVideoFormat_NV12 {
        convert_nv12(bytes, width, height, stride, side)
    } else if subtype == MFVideoFormat_YUY2 {
        convert_yuy2(bytes, width, height, stride, side)
    } else {
        convert(bytes, width, height, stride, side)
    };
    let _ = buffer.Unlock();
    image
}

/// Copies BGRA rows (either direction) into an RGBA picture, scaling down
/// by nearest neighbour when the processor kept the native size.
fn convert(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
) -> Option<egui::ColorImage> {
    let (out_width, out_height) = super::fitted(width, height, side);
    let row_bytes = width as usize * 4;
    let step = stride.unsigned_abs() as usize;
    if step < row_bytes || bytes.len() < step * (height as usize - 1) + row_bytes {
        return None;
    }
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    for y in 0..out_height as usize {
        let source_y = y * height as usize / out_height as usize;
        let row = if stride < 0 {
            height as usize - 1 - source_y
        } else {
            source_y
        };
        let source = &bytes[row * step..row * step + row_bytes];
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let from = &source[source_x * 4..source_x * 4 + 4];
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&[from[2], from[1], from[0], 255]);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// BT.601 limited-range YUV to RGB, as `super` converts its H.264 frames.
fn yuv_rgb(y: i32, u: i32, v: i32) -> [u8; 4] {
    let (c, d, e) = (298 * (y - 16), u - 128, v - 128);
    let channel = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u8;
    [
        channel(c + 409 * e),
        channel(c - 100 * d - 208 * e),
        channel(c + 516 * d),
        255,
    ]
}

/// NV12: a luma plane, then interleaved U/V at half resolution.
fn convert_nv12(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize || bytes.len() < step * height as usize + step * (height as usize / 2)
    {
        return None;
    }
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    let uv_base = step * height as usize;
    for y in 0..out_height as usize {
        let source_y = y * height as usize / out_height as usize;
        let row = if stride < 0 {
            height as usize - 1 - source_y
        } else {
            source_y
        };
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let luma = bytes[row * step + source_x] as i32;
            let uv = uv_base + (row / 2) * step + (source_x / 2) * 2;
            let pixel = yuv_rgb(luma, bytes[uv] as i32, bytes[uv + 1] as i32);
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// YUY2: packed Y0 U Y1 V groups of two pixels.
fn convert_yuy2(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize * 2 || bytes.len() < step * height as usize {
        return None;
    }
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    for y in 0..out_height as usize {
        let source_y = y * height as usize / out_height as usize;
        let row = if stride < 0 {
            height as usize - 1 - source_y
        } else {
            source_y
        };
        let source = &bytes[row * step..];
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let group = (source_x / 2) * 4;
            let luma = source[group + (source_x % 2) * 2] as i32;
            let pixel = yuv_rgb(luma, source[group + 1] as i32, source[group + 3] as i32);
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}
