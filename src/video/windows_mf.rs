//! Windows fallback decoder: Media Foundation's source reader decodes the
//! codecs the in-process H.264 player cannot (HEVC from iPhones, AV1 and
//! VP9 where Windows ships a decoder, WebM and other containers the reader
//! understands), converting to a picture format converted here and resizing
//! in the reader's video processor where it can. Frames stream to the same
//! player the H.264 path feeds, so the controls are identical. The sound
//! still comes from the AAC track `super` reads; a container that is not
//! MP4 plays silently here.
//!
//! One reader configuration refusing a file used to hand the video to the
//! system player, so decoding is tried several ways before giving up:
//! advanced/plain/no video processing, with and without deselecting the
//! other streams, without DXVA, with transcode-only transforms, and with
//! output subtypes in RGB-first and YUV-first orders. A retry only happens
//! while no frame has been sent yet, so the player never sees the same
//! picture twice. Every refusal is logged with Media Foundation's own
//! reason, and the final error names them all.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, HSTRING};

/// How the source reader is asked to process the video.
#[derive(Clone, Copy, Debug)]
enum Processing {
    /// Advanced video processing (Windows 8+): converts and resizes.
    Advanced,
    /// Advanced processing without DXVA, for a hardware decoder that
    /// refuses or produces nothing.
    AdvancedNoDxva,
    /// Advanced processing plus transforms marked transcode-only, which
    /// some decoders hide behind.
    AdvancedTranscode,
    /// Plain video processing: converts, and the frames are scaled here.
    Plain,
    /// No processing attributes at all: the decoder's own output, scaled
    /// and converted here.
    None,
}

/// Which output subtypes are offered to the reader first. A reader that
/// accepted RGB32 but then decoded nothing must not be offered RGB32
/// first again on the retry, or it would fail the same way.
#[derive(Clone, Copy, Debug)]
enum Preference {
    Rgb,
    Yuv,
    Planar,
}

/// One way of asking Media Foundation for the pictures.
#[derive(Clone, Copy, Debug)]
struct Attempt {
    processing: Processing,
    /// Deselect every stream, then select the video one. Some readers
    /// refuse the deselection (or then refuse the video stream), so the
    /// retries leave the selection alone and just read the video stream.
    deselect_all: bool,
    preference: Preference,
}

/// The attempts, best first. Later ones only run while an earlier one
/// sent no frame at all.
const ATTEMPTS: &[Attempt] = &[
    Attempt {
        processing: Processing::Advanced,
        deselect_all: true,
        preference: Preference::Rgb,
    },
    Attempt {
        processing: Processing::Advanced,
        deselect_all: false,
        preference: Preference::Yuv,
    },
    Attempt {
        processing: Processing::Plain,
        deselect_all: false,
        preference: Preference::Planar,
    },
    Attempt {
        processing: Processing::AdvancedNoDxva,
        deselect_all: false,
        preference: Preference::Rgb,
    },
    Attempt {
        processing: Processing::AdvancedTranscode,
        deselect_all: false,
        preference: Preference::Yuv,
    },
    Attempt {
        processing: Processing::None,
        deselect_all: false,
        preference: Preference::Planar,
    },
];

/// Samples that arrive without one convertible picture before an attempt
/// is abandoned for the next: a reader happily decoding into a format
/// this module cannot read would otherwise scan the whole file.
const UNCONVERTED_LIMIT: usize = 60;

/// Decodes `path` from `from`, calling `length` once with the movie's
/// length and `frame` for each picture at its presentation time, scaled so
/// its longest side is at most `side`. `frame` returning false stops the
/// decode early (nobody is listening) and is not an error. Returns how
/// many frames were sent and, on failure, why Windows could not decode
/// the file either; a failure after frames were sent is the caller's to
/// read as the end of the video rather than a reason to start over.
pub fn decode(
    path: &Path,
    from: Duration,
    side: u32,
    length: &mut dyn FnMut(Duration),
    frame: &mut dyn FnMut(Duration, egui::ColorImage) -> bool,
) -> (usize, Result<(), String>) {
    // COM is per-thread: every decoder thread must initialise its own
    // apartment, or Media Foundation calls on later threads fail and the
    // video falls through to the system player. A thread already in
    // another apartment reports that here; Media Foundation usually still
    // works there, so it is logged, not fatal.
    // SAFETY: plain platform initialisation on this thread.
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        log::debug!("[VIDEO] COM initialisation on the decoder thread: {error}");
    }
    // MFStartup is process-wide and both it and COM are reference
    // counted, so they are started once and never shut down: decoder
    // threads come and go, and leaving them up is the safe side. The
    // outcome is kept, so a failed start is reported on every decode,
    // not only the first.
    static STARTED: OnceLock<Option<String>> = OnceLock::new();
    let start_error = STARTED.get_or_init(|| {
        // SAFETY: plain platform initialisation; a failure is reported.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .err()
            .map(|error| error.to_string())
    });
    if let Some(error) = start_error {
        return (0, Err(format!("Media Foundation did not start: {error}")));
    }
    let mut errors = Vec::new();
    for (index, attempt) in ATTEMPTS.iter().enumerate() {
        // SAFETY: every call inside is a Media Foundation interface call
        // on objects it owns; buffers are locked only while copied.
        let (sent, outcome) = unsafe { decode_attempt(path, from, side, *attempt, length, frame) };
        match outcome {
            Ok(()) => {
                if index > 0 {
                    log::info!(
                        "[VIDEO] Media Foundation decoded the video on attempt {} ({attempt:?}) after {} refusal(s)",
                        index + 1,
                        errors.len()
                    );
                }
                return (sent, Ok(()));
            }
            Err(error) => {
                log::warn!(
                    "[VIDEO] Media Foundation attempt {} ({attempt:?}) sent {sent} frame(s) and failed: {error}",
                    index + 1
                );
                if sent > 0 {
                    // Pictures already reached the player: starting over
                    // would replay them, so this is the end of the video.
                    return (sent, Err(error));
                }
                errors.push(format!("attempt {}: {error}", index + 1));
            }
        }
    }
    (
        0,
        Err(format!(
            "Media Foundation could not decode this video ({})",
            errors.join("; ")
        )),
    )
}

/// One attempt at decoding, as [`decode`] describes. The count is the
/// frames `frame` accepted, also when the attempt failed.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn decode_attempt(
    path: &Path,
    from: Duration,
    side: u32,
    attempt: Attempt,
    length: &mut dyn FnMut(Duration),
    frame: &mut dyn FnMut(Duration, egui::ColorImage) -> bool,
) -> (usize, Result<(), String>) {
    let reader = match open_reader(path, attempt.processing) {
        Ok(reader) => reader,
        Err(error) => return (0, Err(error)),
    };
    let mut stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    if attempt.deselect_all
        && let Err(error) = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
    {
        // Not fatal: reading the video stream by index works whether or
        // not the others were deselected, and refusing here used to hand
        // playable videos to the system player.
        log::debug!("[VIDEO] deselecting every stream failed, reading on: {error}");
    }
    if let Err(error) = reader.SetStreamSelection(stream, true) {
        log::debug!("[VIDEO] selecting the video stream failed, reading on: {error}");
    }

    // Every native type the stream offers, not only the first: the first
    // may lack a frame size, and a later one may be a format that can be
    // taken as it is when no conversion is accepted.
    let mut natives = native_types(&reader, stream);
    if natives.is_empty() {
        // The first-video-stream alias found nothing; probe the numbered
        // streams for one whose native type is video.
        for candidate in 0..8u32 {
            let types = native_types(&reader, candidate);
            if types.first().is_some_and(|native| {
                native.GetGUID(&MF_MT_MAJOR_TYPE).ok() == Some(MFMediaType_Video)
            }) {
                log::info!("[VIDEO] Media Foundation video is on stream {candidate}");
                stream = candidate;
                natives = types;
                if let Err(error) = reader.SetStreamSelection(stream, true) {
                    log::debug!("[VIDEO] selecting stream {stream} failed, reading on: {error}");
                }
                break;
            }
        }
    }
    if natives.is_empty() {
        return (0, Err("the video has no native media type".to_owned()));
    }
    for native in &natives {
        log::debug!(
            "[VIDEO] Media Foundation native type {} {:?}",
            subtype_name(&native.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default()),
            frame_size(native)
        );
    }
    let native_size = natives.iter().find_map(|native| frame_size(native));
    let scaled_size = native_size.map(|(width, height)| super::fitted(width, height, side));

    let chosen = match choose_output(&reader, stream, &natives, scaled_size, attempt.preference) {
        Ok(chosen) => chosen,
        Err(error) => return (0, Err(error)),
    };
    log::info!(
        "[VIDEO] Media Foundation decoding as {} (native {:?})",
        subtype_name(&chosen),
        native_size
    );

    if let Some(total) = presentation_duration(&reader) {
        length(total);
    }
    if !from.is_zero() {
        // Seeking lands on a keyframe at or before the target; frames
        // before `from` are dropped in the loop, keeping the last one as
        // the picture showing at `from`. A refused seek only costs the
        // decode up to `from`, which the loop drops the same way.
        let position = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(
            (from.as_nanos() / 100) as i64,
        );
        if let Err(error) = reader.SetCurrentPosition(&GUID::zeroed(), &position) {
            log::debug!(
                "[VIDEO] Media Foundation seek to {from:?} failed, decoding from the start: {error}"
            );
        }
    }

    let mut held: Option<egui::ColorImage> = None;
    let mut sent = 0usize;
    let mut samples = 0usize;
    let mut pictures = 0usize;
    let mut unconverted = 0usize;
    loop {
        let mut flags = 0u32;
        let mut time = 0i64;
        let mut sample = None;
        if let Err(error) = reader.ReadSample(
            stream,
            0,
            None,
            Some(&mut flags),
            Some(&mut time),
            Some(&mut sample),
        ) {
            return (
                sent,
                Err(format!(
                    "reading {} samples stopped: {error}",
                    subtype_name(&chosen)
                )),
            );
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return (
                sent,
                Err(format!(
                    "the Windows decoder stopped (flags {flags:#x}) after {samples} sample(s)"
                )),
            );
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            log::debug!("[VIDEO] Media Foundation changed the current media type mid-stream");
        }
        if let Some(sample) = sample {
            samples += 1;
            let at = Duration::from_nanos(time.max(0) as u64 * 100);
            match picture(&reader, stream, &sample, side, native_size) {
                Some(image) => {
                    pictures += 1;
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
                                return (sent, Ok(()));
                            }
                        }
                        sent += 1;
                        if !frame(at, image) {
                            return (sent, Ok(()));
                        }
                    }
                }
                None => {
                    unconverted += 1;
                    if pictures == 0 && unconverted >= UNCONVERTED_LIMIT {
                        return (
                            sent,
                            Err(format!(
                                "{unconverted} {} sample(s) could not be converted to a picture",
                                subtype_name(&chosen)
                            )),
                        );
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
            sent += 1;
            let _ = frame(from, image);
            return (sent, Ok(()));
        }
        return (
            0,
            Err(format!(
                "Windows decoded no frames ({samples} sample(s), {pictures} picture(s), {unconverted} unconverted, as {})",
                subtype_name(&chosen)
            )),
        );
    }
    (sent, Ok(()))
}

/// A source reader configured as `processing` asks. A refusal is the
/// attempt's failure, named, so the next configuration gets its turn.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn open_reader(path: &Path, processing: Processing) -> Result<IMFSourceReader, String> {
    let attributes: &[&GUID] = match processing {
        Processing::Advanced => &[&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING],
        Processing::AdvancedNoDxva => &[
            &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
            &MF_SOURCE_READER_DISABLE_DXVA,
        ],
        Processing::AdvancedTranscode => &[
            &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
            &MF_SOURCE_READER_ENABLE_TRANSCODE_ONLY_TRANSFORMS,
        ],
        Processing::Plain => &[&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING],
        Processing::None => &[],
    };
    if attributes.is_empty() {
        return MFCreateSourceReaderFromURL(&HSTRING::from(path), None)
            .map_err(|error| format!("Windows cannot open this video: {error}"));
    }
    let mut store = None;
    MFCreateAttributes(&mut store, attributes.len() as u32).map_err(|error| error.to_string())?;
    let store = store.ok_or("no reader attributes")?;
    for attribute in attributes {
        store
            .SetUINT32(*attribute, 1)
            .map_err(|error| error.to_string())?;
    }
    MFCreateSourceReaderFromURL(&HSTRING::from(path), &store)
        .map_err(|error| format!("Windows cannot open this video ({processing:?}): {error}"))
}

/// Every native media type `stream` offers, in the reader's order.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn native_types(reader: &IMFSourceReader, stream: u32) -> Vec<IMFMediaType> {
    let mut types = Vec::new();
    for index in 0..32u32 {
        match reader.GetNativeMediaType(stream, index) {
            Ok(media_type) => types.push(media_type),
            Err(error) => {
                if index == 0 {
                    log::debug!(
                        "[VIDEO] Media Foundation stream {stream} has no native type: {error}"
                    );
                }
                break;
            }
        }
    }
    types
}

/// The output subtypes in the order `preference` offers them. Every one
/// has a converter in [`picture`], so an accepted type can be shown.
fn subtypes(preference: Preference) -> &'static [GUID] {
    match preference {
        Preference::Rgb => &[
            MFVideoFormat_RGB32,
            MFVideoFormat_ARGB32,
            MFVideoFormat_RGB24,
            MFVideoFormat_NV12,
            MFVideoFormat_IYUV,
            MFVideoFormat_P010,
            MFVideoFormat_YV12,
            MFVideoFormat_YUY2,
            MFVideoFormat_UYVY,
            MFVideoFormat_YVYU,
        ],
        Preference::Yuv => &[
            MFVideoFormat_NV12,
            MFVideoFormat_IYUV,
            MFVideoFormat_P010,
            MFVideoFormat_YUY2,
            MFVideoFormat_UYVY,
            MFVideoFormat_YV12,
            MFVideoFormat_YVYU,
            MFVideoFormat_RGB24,
            MFVideoFormat_RGB32,
            MFVideoFormat_ARGB32,
        ],
        Preference::Planar => &[
            MFVideoFormat_IYUV,
            MFVideoFormat_YV12,
            MFVideoFormat_P010,
            MFVideoFormat_NV12,
            MFVideoFormat_RGB24,
            MFVideoFormat_YUY2,
            MFVideoFormat_UYVY,
            MFVideoFormat_YVYU,
            MFVideoFormat_RGB32,
            MFVideoFormat_ARGB32,
        ],
    }
}

/// Whether [`picture`] can convert `subtype`.
fn convertible(subtype: &GUID) -> bool {
    [
        MFVideoFormat_RGB32,
        MFVideoFormat_ARGB32,
        MFVideoFormat_RGB24,
        MFVideoFormat_NV12,
        MFVideoFormat_IYUV,
        MFVideoFormat_YV12,
        MFVideoFormat_P010,
        MFVideoFormat_YUY2,
        MFVideoFormat_UYVY,
        MFVideoFormat_YVYU,
    ]
    .contains(subtype)
}

/// A readable name for a subtype, for the log and the error a refusal
/// ends in. The compressed ones name what the file actually is.
fn subtype_name(subtype: &GUID) -> &'static str {
    match *subtype {
        MFVideoFormat_RGB32 => "RGB32",
        MFVideoFormat_ARGB32 => "ARGB32",
        MFVideoFormat_RGB24 => "RGB24",
        MFVideoFormat_NV12 => "NV12",
        MFVideoFormat_IYUV => "IYUV",
        MFVideoFormat_YV12 => "YV12",
        MFVideoFormat_P010 => "P010",
        MFVideoFormat_YUY2 => "YUY2",
        MFVideoFormat_UYVY => "UYVY",
        MFVideoFormat_YVYU => "YVYU",
        MFVideoFormat_H264 => "H.264",
        MFVideoFormat_HEVC | MFVideoFormat_H265 => "HEVC",
        MFVideoFormat_AV1 => "AV1",
        MFVideoFormat_VP80 => "VP8",
        MFVideoFormat_VP90 => "VP9",
        MFVideoFormat_WMV3 => "WMV3",
        MFVideoFormat_WVC1 => "VC-1",
        MFVideoFormat_MJPG => "MJPEG",
        MFVideoFormat_MP4V => "MPEG-4",
        MFVideoFormat_MPEG2 => "MPEG-2",
        _ => "an unnamed format",
    }
}

/// Asks the reader for an output type until it accepts one, returning the
/// subtype it took. Scaled first (the processor resizes, so frames cross
/// small), then native-sized (scaled here instead); bare types first,
/// then types carrying the native type's frame rate, aspect and colour
/// description, which some decoders insist on; and finally each native
/// type itself, when it is already a format converted here. Every
/// refusal is logged, and the error keeps the last few.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn choose_output(
    reader: &IMFSourceReader,
    stream: u32,
    natives: &[IMFMediaType],
    scaled_size: Option<(u32, u32)>,
    preference: Preference,
) -> Result<GUID, String> {
    let native = natives.first();
    let mut refusals: Vec<String> = Vec::new();
    for from_native in [false, true] {
        for sized in [true, false] {
            if sized && scaled_size.is_none() {
                continue;
            }
            for subtype in subtypes(preference) {
                // The scaled pass only offers the formats a processor
                // commonly scales; the rest get their turn native-sized.
                if sized
                    && ![
                        MFVideoFormat_RGB32,
                        MFVideoFormat_ARGB32,
                        MFVideoFormat_RGB24,
                        MFVideoFormat_NV12,
                        MFVideoFormat_IYUV,
                        MFVideoFormat_P010,
                    ]
                    .contains(subtype)
                {
                    continue;
                }
                let size = if sized { scaled_size } else { None };
                let want = match want_type(subtype, size, from_native.then_some(native).flatten()) {
                    Ok(want) => want,
                    Err(error) => {
                        refusals.push(error);
                        continue;
                    }
                };
                match reader.SetCurrentMediaType(stream, None, &want) {
                    Ok(()) => return Ok(*subtype),
                    Err(error) => {
                        let what = format!(
                            "{}{}{}",
                            subtype_name(subtype),
                            if sized { " scaled" } else { "" },
                            if from_native {
                                " from the native type"
                            } else {
                                ""
                            }
                        );
                        log::debug!("[VIDEO] Media Foundation refused {what}: {error}");
                        refusals.push(format!("{what}: {error}"));
                    }
                }
            }
        }
    }
    // No conversion accepted: a native type that is already convertible
    // (an uncompressed or lightly wrapped stream) can be read as it is.
    for native in natives {
        let Ok(subtype) = native.GetGUID(&MF_MT_SUBTYPE) else {
            continue;
        };
        if !convertible(&subtype) {
            continue;
        }
        match reader.SetCurrentMediaType(stream, None, native) {
            Ok(()) => return Ok(subtype),
            Err(error) => {
                let what = format!("native {}", subtype_name(&subtype));
                log::debug!("[VIDEO] Media Foundation refused {what}: {error}");
                refusals.push(format!("{what}: {error}"));
            }
        }
    }
    let tail = refusals
        .iter()
        .rev()
        .take(3)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    Err(format!(
        "Windows cannot convert this video ({} refusals, last: {tail})",
        refusals.len()
    ))
}

/// An output media type of `subtype`, at `size` when the processor is to
/// scale, carrying the native type's timing and colour description when
/// `native` is given. Copied attributes are best-effort: one the reader
/// will not take must not lose the whole candidate.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn want_type(
    subtype: &GUID,
    size: Option<(u32, u32)>,
    native: Option<&IMFMediaType>,
) -> Result<IMFMediaType, String> {
    let want = MFCreateMediaType().map_err(|error| error.to_string())?;
    if let Some(native) = native {
        for attribute in [&MF_MT_FRAME_RATE, &MF_MT_PIXEL_ASPECT_RATIO] {
            if let Ok(value) = native.GetUINT64(attribute) {
                let _ = want.SetUINT64(attribute, value);
            }
        }
        for attribute in [
            &MF_MT_INTERLACE_MODE,
            &MF_MT_VIDEO_ROTATION,
            &MF_MT_VIDEO_NOMINAL_RANGE,
            &MF_MT_YUV_MATRIX,
            &MF_MT_TRANSFER_FUNCTION,
            &MF_MT_VIDEO_PRIMARIES,
            &MF_MT_VIDEO_CHROMA_SITING,
        ] {
            if let Ok(value) = native.GetUINT32(attribute) {
                let _ = want.SetUINT32(attribute, value);
            }
        }
    }
    want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|error| error.to_string())?;
    want.SetGUID(&MF_MT_SUBTYPE, subtype)
        .map_err(|error| error.to_string())?;
    if let Some((width, height)) = size {
        want.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(width) << 32) | u64::from(height),
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(want)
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

/// How a YUV picture's values map to RGB: its matrix (BT.709 or BT.601)
/// and whether its range is the full 0-255 or the limited 16-235.
#[derive(Clone, Copy)]
struct Colour {
    bt709: bool,
    full_range: bool,
}

impl Colour {
    /// Read from the current media type. Without a named matrix, a
    /// picture at least 720 lines high is taken as BT.709, as players
    /// commonly assume; P010's BT.2020 is read as BT.709, which is close.
    #[allow(unsafe_op_in_unsafe_fn)]
    unsafe fn of(media_type: &IMFMediaType, height: u32) -> Self {
        // MFVideoTransferMatrix: BT.709 is 1, BT.601 is 2, BT.2020 is 4
        // and 5. MFNominalRange: normal (limited) is 1, wide (full) is 2.
        let bt709 = match media_type.GetUINT32(&MF_MT_YUV_MATRIX) {
            Ok(2) => false,
            Ok(_) => true,
            Err(_) => height >= 720,
        };
        let full_range = media_type.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) == Ok(2);
        Self { bt709, full_range }
    }
}

/// One decoded sample as an RGBA picture no larger than `side` on its
/// longest side. `fallback_size` is the native size, for a current media
/// type that does not name one. A negative stride means the rows run
/// bottom-up.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn picture(
    reader: &IMFSourceReader,
    stream: u32,
    sample: &IMFSample,
    side: u32,
    fallback_size: Option<(u32, u32)>,
) -> Option<egui::ColorImage> {
    let current = reader.GetCurrentMediaType(stream).ok()?;
    let (width, height) = frame_size(&current).or(fallback_size)?;
    let subtype = current.GetGUID(&MF_MT_SUBTYPE).ok()?;
    let default_stride = match subtype {
        MFVideoFormat_RGB32 | MFVideoFormat_ARGB32 => width as i32 * 4,
        MFVideoFormat_RGB24 => width as i32 * 3,
        MFVideoFormat_NV12 | MFVideoFormat_IYUV | MFVideoFormat_YV12 => width as i32,
        MFVideoFormat_P010 | MFVideoFormat_YUY2 | MFVideoFormat_UYVY | MFVideoFormat_YVYU => {
            width as i32 * 2
        }
        _ => {
            log::debug!(
                "[VIDEO] Media Foundation sample in {}, which is not converted here",
                subtype_name(&subtype)
            );
            return None;
        }
    };
    let stride = current
        .GetUINT32(&MF_MT_DEFAULT_STRIDE)
        .map(|stride| stride as i32)
        .ok()
        .filter(|stride| *stride != 0)
        .unwrap_or(default_stride);
    let colour = Colour::of(&current, height);
    let buffer = sample.ConvertToContiguousBuffer().ok()?;
    let mut data = std::ptr::null_mut();
    let mut len = 0u32;
    buffer.Lock(&mut data, None, Some(&mut len)).ok()?;
    let bytes = std::slice::from_raw_parts(data, len as usize);
    let image = match subtype {
        MFVideoFormat_RGB32 | MFVideoFormat_ARGB32 => {
            convert_bgr(bytes, width, height, stride, side, 4)
        }
        MFVideoFormat_RGB24 => convert_bgr(bytes, width, height, stride, side, 3),
        MFVideoFormat_NV12 => convert_nv12(bytes, width, height, stride, side, colour),
        MFVideoFormat_IYUV => convert_planar(bytes, width, height, stride, side, colour, false),
        MFVideoFormat_YV12 => convert_planar(bytes, width, height, stride, side, colour, true),
        MFVideoFormat_P010 => convert_p010(bytes, width, height, stride, side, colour),
        MFVideoFormat_YUY2 => {
            convert_packed_yuv(bytes, width, height, stride, side, colour, (1, 3))
        }
        MFVideoFormat_UYVY => {
            convert_packed_yuv(bytes, width, height, stride, side, colour, (0, 2))
        }
        MFVideoFormat_YVYU => {
            convert_packed_yuv(bytes, width, height, stride, side, colour, (3, 1))
        }
        _ => None,
    };
    let _ = buffer.Unlock();
    image
}

/// The row of the source picture that output row `y` (of `out_height`)
/// reads, honouring a bottom-up (negative) stride.
fn source_row(y: usize, height: u32, out_height: u32, stride: i32) -> usize {
    let source_y = y * height as usize / out_height as usize;
    if stride < 0 {
        height as usize - 1 - source_y
    } else {
        source_y
    }
}

/// Copies BGR rows (3 or 4 bytes a pixel, either direction) into an RGBA
/// picture, scaling down by nearest neighbour when the processor kept the
/// native size.
fn convert_bgr(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
    bytes_per_pixel: usize,
) -> Option<egui::ColorImage> {
    let (out_width, out_height) = super::fitted(width, height, side);
    let row_bytes = width as usize * bytes_per_pixel;
    let step = stride.unsigned_abs() as usize;
    if step < row_bytes || bytes.len() < step * (height as usize - 1) + row_bytes {
        return None;
    }
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    for y in 0..out_height as usize {
        let row = source_row(y, height, out_height, stride);
        let source = &bytes[row * step..row * step + row_bytes];
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let from = &source[source_x * bytes_per_pixel..][..3];
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&[from[2], from[1], from[0], 255]);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// One YUV pixel in RGB, by the picture's matrix and range.
fn yuv_rgb(y: i32, u: i32, v: i32, colour: Colour) -> [u8; 4] {
    let (d, e) = (u - 128, v - 128);
    let (base, r, g_u, g_v, b) = match (colour.bt709, colour.full_range) {
        (false, false) => (298 * (y - 16), 409, -100, -208, 516),
        (false, true) => (256 * y, 359, -88, -183, 454),
        (true, false) => (298 * (y - 16), 459, -55, -136, 541),
        (true, true) => (256 * y, 403, -48, -120, 475),
    };
    let channel = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u8;
    [
        channel(base + r * e),
        channel(base + g_u * d + g_v * e),
        channel(base + b * d),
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
    colour: Colour,
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize {
        return None;
    }
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    let uv_base = step * height as usize;
    for y in 0..out_height as usize {
        let row = source_row(y, height, out_height, stride);
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let luma = *bytes.get(row * step + source_x)? as i32;
            let uv = uv_base + (row / 2) * step + (source_x / 2) * 2;
            let pixel = yuv_rgb(
                luma,
                *bytes.get(uv)? as i32,
                *bytes.get(uv + 1)? as i32,
                colour,
            );
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// P010: NV12 with each sample in the high bits of a little-endian
/// 16-bit word, as 10-bit HEVC and AV1 decoders offer it. The top eight
/// bits are the value the 8-bit conversion wants.
fn convert_p010(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
    colour: Colour,
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize * 2 {
        return None;
    }
    let sample = |at: usize| -> Option<i32> {
        let word = u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]);
        Some(i32::from(word >> 8))
    };
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    let uv_base = step * height as usize;
    for y in 0..out_height as usize {
        let row = source_row(y, height, out_height, stride);
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let luma = sample(row * step + source_x * 2)?;
            let uv = uv_base + (row / 2) * step + (source_x / 2) * 4;
            let pixel = yuv_rgb(luma, sample(uv)?, sample(uv + 2)?, colour);
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// IYUV (and YV12 with its chroma planes swapped): a luma plane, then U
/// and V planes at half resolution in each direction.
fn convert_planar(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
    colour: Colour,
    swapped: bool,
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize {
        return None;
    }
    let chroma_step = step.div_ceil(2);
    let chroma_height = (height as usize).div_ceil(2);
    let first_plane = step * height as usize;
    let second_plane = first_plane + chroma_step * chroma_height;
    let (u_plane, v_plane) = if swapped {
        (second_plane, first_plane)
    } else {
        (first_plane, second_plane)
    };
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    for y in 0..out_height as usize {
        let row = source_row(y, height, out_height, stride);
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let luma = *bytes.get(row * step + source_x)? as i32;
            let chroma = (row / 2) * chroma_step + source_x / 2;
            let pixel = yuv_rgb(
                luma,
                *bytes.get(u_plane + chroma)? as i32,
                *bytes.get(v_plane + chroma)? as i32,
                colour,
            );
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}

/// Packed 4:2:2 (YUY2, UYVY, YVYU): groups of two pixels sharing one U
/// and one V, at the byte offsets `chroma` names within the group; the
/// luma bytes are the other two, in order.
fn convert_packed_yuv(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    side: u32,
    colour: Colour,
    chroma: (usize, usize),
) -> Option<egui::ColorImage> {
    let step = stride.unsigned_abs() as usize;
    if step < width as usize * 2 {
        return None;
    }
    let luma_offsets: [usize; 2] = match chroma {
        (0, 2) => [1, 3],
        _ => [0, 2],
    };
    let (out_width, out_height) = super::fitted(width, height, side);
    let mut rgba = vec![0u8; out_width as usize * out_height as usize * 4];
    for y in 0..out_height as usize {
        let row = source_row(y, height, out_height, stride);
        let source = bytes.get(row * step..)?;
        for x in 0..out_width as usize {
            let source_x = x * width as usize / out_width as usize;
            let group = (source_x / 2) * 4;
            let luma = *source.get(group + luma_offsets[source_x % 2])? as i32;
            let pixel = yuv_rgb(
                luma,
                *source.get(group + chroma.0)? as i32,
                *source.get(group + chroma.1)? as i32,
                colour,
            );
            let to = &mut rgba[(y * out_width as usize + x) * 4..][..4];
            to.copy_from_slice(&pixel);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [out_width as usize, out_height as usize],
        &rgba,
    ))
}
