//! Turns a picture into a WhatsApp sticker: a square crop scaled to 512
//! pixels, encoded as a still WebP under WhatsApp's 100 KB limit, with the
//! chosen emojis in its metadata.
//!
//! A sticker can also carry a sound (an audio sticker): phones only play
//! the sound on an animated WebP, so a still picture is made into a
//! looping animation as long as its sound, trimmed to ten seconds and
//! converted to OGG/Opus, the format phones play for it.
//! A video becomes an animated WebP sticker, trimmed to five seconds.

use std::path::{Path, PathBuf};

use crate::model::{StickerCrop, StickerSound};

/// WhatsApp's sticker side, in pixels.
pub const SIDE: u32 = 512;
/// WhatsApp rejects still stickers larger than this.
const LIMIT: usize = 100 * 1024;
/// WhatsApp rejects animated stickers larger than this.
const ANIMATED_LIMIT: usize = 500 * 1024;
/// The longest sound an audio sticker carries, in seconds.
pub const SOUND_SECONDS: f32 = 10.0;
/// The longest video sticker, in seconds.
pub const VIDEO_SECONDS: f32 = 5.0;
/// Frames a second kept from a video: enough motion to read, few enough
/// that five seconds of 512-pixel frames can fit the animated limit.
const VIDEO_FPS: u32 = 15;

/// A picture's size and whether it has any transparent pixel.
pub fn inspect(bytes: &[u8]) -> Result<(u32, u32, bool), String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|error| format!("This picture could not be read: {error}"))?;
    let transparent =
        picture.color().has_alpha() && picture.to_rgba8().pixels().any(|pixel| pixel[3] < 255);
    Ok((picture.width(), picture.height(), transparent))
}

/// Makes the sticker. Without `transparent`, see-through areas become white.
pub fn make(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
    emojis: &[String],
) -> Result<Vec<u8>, String> {
    make_inner(bytes, crop, transparent, emojis, None)
}

/// Makes a picture sticker that will carry a sound of `sound_seconds`:
/// the same picture as a looping animated WebP, because phones do not
/// play an audio sticker whose picture is still.
pub fn make_for_sound(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
    emojis: &[String],
    sound_seconds: f32,
) -> Result<Vec<u8>, String> {
    make_inner(bytes, crop, transparent, emojis, Some(sound_seconds))
}

fn make_inner(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
    emojis: &[String],
    sound_seconds: Option<f32>,
) -> Result<Vec<u8>, String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|error| format!("This picture could not be read: {error}"))?
        .to_rgba8();
    let crop = crop.clamped(picture.width(), picture.height());
    let square =
        image::imageops::crop_imm(&picture, crop.x, crop.y, crop.side, crop.side).to_image();
    let mut sticker =
        image::imageops::resize(&square, SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    if !transparent {
        for pixel in sticker.pixels_mut() {
            let alpha = f32::from(pixel[3]) / 255.0;
            for channel in 0..3 {
                pixel[channel] =
                    (f32::from(pixel[channel]) * alpha + 255.0 * (1.0 - alpha)).round() as u8;
            }
            pixel[3] = 255;
        }
    }
    let webp = match sound_seconds {
        Some(seconds) => encode_looping(&sticker, seconds)?,
        None => encode(&sticker)?,
    };
    Ok(with_emojis(webp, emojis))
}

/// One picture as a looping animated WebP as long as its sound: the same
/// frame twice, so the file stays small while phones treat the sticker
/// as animated and play its sound. The second frame's alpha differs by
/// one least-significant step everywhere, invisibly, because the
/// encoder folds two identical (or near-identical) frames back into a
/// still.
fn encode_looping(sticker: &image::RgbaImage, sound_seconds: f32) -> Result<Vec<u8>, String> {
    let total_ms = ((sound_seconds.clamp(1.0, SOUND_SECONDS)) * 1000.0) as u32;
    let mut second = sticker.clone();
    for pixel in second.pixels_mut() {
        pixel[3] = if pixel[3] == 0 { 1 } else { pixel[3] - 1 };
    }
    let frames = [(sticker.clone(), 0), (second, total_ms / 2)];
    let kept: Vec<&(image::RgbaImage, u32)> = frames.iter().collect();
    for quality in [72.0, 52.0, 36.0] {
        let webp = encode_animated(&kept, total_ms, quality)?;
        if webp.len() <= ANIMATED_LIMIT {
            return Ok(webp);
        }
    }
    Err("This picture is too detailed to fit WhatsApp's animated sticker size".to_owned())
}

/// A lossy still WebP, lowering quality until it fits WhatsApp's limit.
fn encode(sticker: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut smallest = Vec::new();
    for quality in [85.0, 70.0, 55.0, 40.0, 25.0] {
        let webp = encode_at(sticker, quality)?;
        if webp.len() <= LIMIT {
            return Ok(webp);
        }
        smallest = webp;
    }
    Ok(smallest)
}

/// One pass of libwebp's simple lossy encoder, which keeps the alpha channel.
fn encode_at(sticker: &image::RgbaImage, quality: f32) -> Result<Vec<u8>, String> {
    let (width, height) = sticker.dimensions();
    let mut output: *mut u8 = std::ptr::null_mut();
    // SAFETY: the buffer holds width * height RGBA pixels with a stride of
    // width * 4, and libwebp allocates `output`, which is copied out and
    // released with WebPFree before returning.
    let bytes = unsafe {
        let size = libwebp_sys::WebPEncodeRGBA(
            sticker.as_raw().as_ptr(),
            width as i32,
            height as i32,
            (width * 4) as i32,
            quality,
            &mut output,
        );
        if output.is_null() {
            return Err("Could not encode the sticker".to_owned());
        }
        let bytes = std::slice::from_raw_parts(output, size).to_vec();
        libwebp_sys::WebPFree(output.cast());
        bytes
    };
    if bytes.is_empty() {
        return Err("Could not encode the sticker".to_owned());
    }
    Ok(bytes)
}

/// Trims a chosen sound to [`SOUND_SECONDS`] and converts it to the
/// OGG/Opus file an audio sticker carries, written under `dir`. Only the
/// first ten seconds are kept, cut at exactly that sample; a short fade
/// at the cut keeps it from clicking. A sound that is already shorter is
/// kept whole, untouched but for the conversion.
pub fn make_sound(source: &Path, dir: &Path) -> Result<StickerSound, String> {
    let (mut samples, total) = decode_sound(source)?;
    if samples.is_empty() {
        return Err("This sound could not be read".to_owned());
    }
    let limit = (crate::voice::RATE as f32 * SOUND_SECONDS) as usize;
    let trimmed = match total {
        Some(seconds) => seconds > SOUND_SECONDS + 0.05,
        None => samples.len() >= limit,
    };
    samples.truncate(limit);
    if trimmed {
        // Fade the last 30 ms so the cut does not click.
        let fade = (crate::voice::RATE as usize * 30 / 1000).min(samples.len());
        let start = samples.len() - fade;
        for (index, sample) in samples[start..].iter_mut().enumerate() {
            *sample *= 1.0 - index as f32 / fade.max(1) as f32;
        }
    }
    let seconds = samples.len() as f32 / crate::voice::RATE as f32;
    let bytes = crate::voice::encode(&samples)?;
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let path = dir.join(format!(
        "sound-{}.ogg",
        super::sticker_store::content_hash(&bytes)
    ));
    std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
    Ok(StickerSound {
        path,
        name: source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        seconds,
        trimmed_from: trimmed.then_some(total).flatten(),
    })
}

/// Mono 48 kHz samples from a sound file, at most [`SOUND_SECONDS`] of
/// them, and the file's whole length in seconds when it can be known
/// without decoding all of it. OGG/Opus, MP3, M4A/AAC, WAV and OGG/Vorbis
/// decode in-process; anything else goes through `ffmpeg` when present.
fn decode_sound(source: &Path) -> Result<(Vec<f32>, Option<f32>), String> {
    let limit = (crate::voice::RATE as f32 * SOUND_SECONDS) as usize;
    if let Ok(bytes) = std::fs::read(source)
        && bytes.starts_with(b"OggS")
        && let Ok(samples) = crate::voice::decode(&bytes)
    {
        let total = samples.len() as f32 / crate::voice::RATE as f32;
        return Ok((samples[..samples.len().min(limit)].to_vec(), Some(total)));
    }
    if let Ok(decoded) = decode_sound_rodio(source, limit) {
        return Ok(decoded);
    }
    decode_sound_ffmpeg(source, limit).ok_or_else(|| "This sound could not be read".to_owned())
}

/// [`decode_sound`] through rodio, stopping once ten seconds are kept and
/// the whole length is known; when it is not, the rest is counted, not
/// kept, so the maker can still say the sound was trimmed.
fn decode_sound_rodio(source: &Path, limit: usize) -> Result<(Vec<f32>, Option<f32>), String> {
    use rodio::Source;
    let file = std::fs::File::open(source).map_err(|error| error.to_string())?;
    let decoder = rodio::Decoder::try_from(file).map_err(|error| error.to_string())?;
    let channels = usize::from(decoder.channels().get().max(1));
    let rate = decoder.sample_rate().get().max(1);
    let mut total = decoder
        .total_duration()
        .map(|duration| duration.as_secs_f32());
    // Interleaved samples covering the kept seconds, plus a frame to tell
    // a sound of exactly ten seconds from a longer one.
    let keep = (limit as u64 * u64::from(rate) / u64::from(crate::voice::RATE)) as usize;
    let mut interleaved: Vec<f32> = Vec::new();
    let mut frames = 0u64;
    // Counting stops at an hour: past that the exact length no longer
    // matters, only that the sound is trimmed.
    let count_cap = u64::from(rate) * 3600;
    for sample in decoder {
        if frames % channels as u64 == 0 && frames / channels as u64 > count_cap {
            break;
        }
        if interleaved.len() < (keep + 1) * channels {
            interleaved.push(sample);
        } else if total.is_some() {
            break;
        }
        frames += 1;
    }
    if total.is_none() && frames > 0 {
        total = Some(frames as f32 / channels as f32 / rate as f32);
    }
    let mut samples = crate::voice::mono_at_rate(&interleaved, channels as u16, rate);
    samples.truncate(limit);
    if samples.is_empty() {
        return Err("no sound decoded".to_owned());
    }
    Ok((samples, total))
}

/// [`decode_sound`] through `ffmpeg`, for the formats rodio does not
/// decode (FLAC, raw AAC, WMA and the like). `None` without `ffmpeg`.
fn decode_sound_ffmpeg(source: &Path, limit: usize) -> Option<(Vec<f32>, Option<f32>)> {
    if !ffmpeg_present() {
        return None;
    }
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(source)
        .args([
            "-vn",
            "-t",
            &SOUND_SECONDS.to_string(),
            "-ac",
            "1",
            "-ar",
            &crate::voice::RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.len() < 4 {
        return None;
    }
    let mut samples: Vec<f32> = output
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    samples.truncate(limit);
    (!samples.is_empty()).then(|| (samples, probe_seconds(source)))
}

/// A media file's length in seconds from `ffprobe`, when present.
fn probe_seconds(source: &Path) -> Option<f32> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(source)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Whether `ffmpeg` is available for the codecs decoded nowhere else.
fn ffmpeg_present() -> bool {
    static KNOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KNOWN.get_or_init(|| {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// A chosen video's poster frame (written under `dir`, for the cropper),
/// its size as shown with rotation applied, and its length in seconds.
/// H.264 MP4/MOV, GIF, animated WebP and APNG are read in-process; other
/// videos go through `ffmpeg` when present.
pub fn inspect_video(source: &Path, dir: &Path) -> Result<(PathBuf, u32, u32, f32), String> {
    let (poster, width, height, seconds) = video_poster(source)
        .or_else(|| video_poster_ffmpeg(source))
        .ok_or_else(|| {
            if ffmpeg_present() {
                "This video could not be read".to_owned()
            } else {
                "This video could not be read here. MP4 videos and GIFs work; \
                 other videos need ffmpeg installed"
                    .to_owned()
            }
        })?;
    if width == 0 || height == 0 {
        return Err("This video could not be read".to_owned());
    }
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let path = dir.join(format!(
        "poster-{}.png",
        super::sticker_store::content_hash(&poster)
    ));
    std::fs::write(&path, &poster).map_err(|error| error.to_string())?;
    Ok((path, width, height, seconds))
}

/// Makes an animated sticker from the first [`VIDEO_SECONDS`] of a video:
/// frames starting before the limit are kept at their own times (the last
/// frame's showing is cut at the limit, nothing is sped up or stretched),
/// cropped to `crop` and scaled to 512 pixels. Quality and then frame
/// rate step down until it fits WhatsApp's animated limit; a video too
/// detailed even then is refused rather than sent oversized.
pub fn make_video(source: &Path, crop: StickerCrop, emojis: &[String]) -> Result<Vec<u8>, String> {
    make_video_inner(source, crop, emojis, None)
}

/// [`make_video`] for a sticker that will carry a sound: even a video of
/// one picture stays animated, or phones will not play the sound.
pub fn make_video_for_sound(
    source: &Path,
    crop: StickerCrop,
    emojis: &[String],
    sound_seconds: f32,
) -> Result<Vec<u8>, String> {
    make_video_inner(source, crop, emojis, Some(sound_seconds))
}

fn make_video_inner(
    source: &Path,
    crop: StickerCrop,
    emojis: &[String],
    sound_seconds: Option<f32>,
) -> Result<Vec<u8>, String> {
    let (frames, total_ms) = video_frames(source, crop)
        .or_else(|| video_frames_ffmpeg(source, crop))
        .ok_or_else(|| "This video could not be read".to_owned())?;
    if frames.is_empty() {
        return Err("This video could not be read".to_owned());
    }
    if frames.len() == 1 {
        // A video of one picture is a still sticker, unless it carries a
        // sound: then it loops like a picture sticker with a sound.
        let webp = match sound_seconds {
            Some(seconds) => encode_looping(&frames[0].0, seconds)?,
            None => encode(&frames[0].0)?,
        };
        return Ok(with_emojis(webp, emojis));
    }
    for (step, quality) in [
        (1usize, 72.0f32),
        (1, 52.0),
        (2, 52.0),
        (2, 36.0),
        (3, 36.0),
    ] {
        let kept: Vec<&(image::RgbaImage, u32)> = frames.iter().step_by(step).collect();
        if kept.len() < 2 {
            continue;
        }
        let webp = encode_animated(&kept, total_ms, quality)?;
        if webp.len() <= ANIMATED_LIMIT {
            return Ok(with_emojis(webp, emojis));
        }
    }
    Err(
        "This video is too detailed to fit WhatsApp's animated sticker size, \
         even trimmed to five seconds"
            .to_owned(),
    )
}

/// The sticker metadata every made sticker carries.
fn with_emojis(webp: Vec<u8>, emojis: &[String]) -> Vec<u8> {
    let info = crate::sticker_meta::StickerInfo {
        pack_id: "zapfast".to_owned(),
        pack_name: "We-App".to_owned(),
        emojis: emojis.to_vec(),
        ..Default::default()
    };
    crate::sticker_meta::write(&webp, &info).unwrap_or(webp)
}

/// Frames as a lossy animated WebP, each shown from its own millisecond
/// until the next, the last until `total_ms`.
fn encode_animated(
    frames: &[&(image::RgbaImage, u32)],
    total_ms: u32,
    quality: f32,
) -> Result<Vec<u8>, String> {
    use webp_animation::prelude::*;
    let mut encoder = Encoder::new_with_options(
        (SIDE, SIDE),
        EncoderOptions {
            encoding_config: Some(EncodingConfig {
                quality,
                encoding_type: EncodingType::Lossy(LossyEncodingConfig::default()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .map_err(|_| "Could not encode the sticker".to_owned())?;
    for (frame, at) in frames {
        encoder
            .add_frame(frame.as_raw(), *at as i32)
            .map_err(|_| "Could not encode the sticker".to_owned())?;
    }
    let total = total_ms.max(frames.last().map_or(0, |(_, at)| at + 20));
    encoder
        .finalize(total as i32)
        .map(|webp| webp.to_vec())
        .map_err(|_| "Could not encode the sticker".to_owned())
}

/// Crops one frame to the sticker square and scales it to [`SIDE`].
fn sticker_frame(frame: &image::RgbaImage, crop: StickerCrop) -> image::RgbaImage {
    let crop = crop.clamped(frame.width(), frame.height());
    let square = image::imageops::crop_imm(frame, crop.x, crop.y, crop.side, crop.side).to_image();
    if square.dimensions() == (SIDE, SIDE) {
        square
    } else {
        image::imageops::resize(&square, SIDE, SIDE, image::imageops::FilterType::Triangle)
    }
}

/// Keeps the frames that start before the limit, at most [`VIDEO_FPS`] a
/// second, and the millisecond the showing ends: the video's own length
/// or the limit, whichever comes first. `frames` carry their start times
/// in order; the first frame's start is taken as zero, so an edit list or
/// a composition offset cannot eat into the five seconds.
fn trimmed_frames(
    frames: Vec<(image::RgbaImage, u32)>,
    total_ms: u32,
) -> (Vec<(image::RgbaImage, u32)>, u32) {
    let limit = (VIDEO_SECONDS * 1000.0) as u32;
    let first = frames.first().map_or(0, |(_, at)| *at);
    let total = total_ms.saturating_sub(first).clamp(1, limit);
    let step = 1000 / VIDEO_FPS;
    let mut kept: Vec<(image::RgbaImage, u32)> = Vec::new();
    let mut next = 0u32;
    for (frame, at) in frames {
        let at = at.saturating_sub(first);
        if at >= limit {
            break;
        }
        if kept.is_empty() || at >= next {
            next = at + step;
            kept.push((frame, at));
        }
    }
    // The showing must end after the last kept frame starts.
    let total = match kept.last() {
        Some((_, at)) if total <= *at => (*at + step).min(limit),
        _ => total,
    };
    (kept, total)
}

/// The first five seconds of a video read in-process, cropped and scaled,
/// with the millisecond the showing ends. `None` when this is not a
/// format read here, so the caller can try `ffmpeg`.
fn video_frames(source: &Path, crop: StickerCrop) -> Option<(Vec<(image::RgbaImage, u32)>, u32)> {
    if let Some(frames) = image_frames(source, crop) {
        return Some(frames);
    }
    mp4_frames(source, crop)
}

/// A poster PNG, size and length from a video read in-process.
fn video_poster(source: &Path) -> Option<(Vec<u8>, u32, u32, f32)> {
    if let Some(poster) = image_poster(source) {
        return Some(poster);
    }
    mp4_poster(source)
}

/// Whether the file starts as a GIF, WebP or PNG: the animated pictures
/// read frame by frame here.
fn animated_picture(source: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(source).ok()?;
    let picture = bytes.starts_with(b"GIF8")
        || bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP");
    // A picture larger than this is not decoded whole into memory.
    (picture && bytes.len() <= 64 * 1024 * 1024).then_some(bytes)
}

/// Frames of a GIF, animated WebP or APNG with their start times, before
/// cropping, and the whole length summed from the delays. Making stops a
/// little past the limit; inspecting counts the delays to the end (to two
/// minutes, so a huge file cannot run forever) to report the length.
fn picture_frames(bytes: &[u8], count_all: bool) -> Option<(Vec<(image::RgbaImage, u32)>, u32)> {
    use image::AnimationDecoder;
    let limit = if count_all {
        120_000
    } else {
        (VIDEO_SECONDS * 1000.0) as u32
    };
    let mut frames: Vec<(image::RgbaImage, u32)> = Vec::new();
    let mut clock = 0u32;
    let mut next = 0u32;
    // Keep at most the sticker frame rate (the first two frames always,
    // so a very short animation stays animated), however fast the
    // picture itself moves: five seconds of full-size frames is the
    // memory bound, not the file's frame count.
    fn push(
        frame: image::RgbaImage,
        delay: u32,
        frames: &mut Vec<(image::RgbaImage, u32)>,
        clock: &mut u32,
        next: &mut u32,
    ) {
        let limit = (VIDEO_SECONDS * 1000.0) as u32;
        if *clock < limit && (frames.len() < 2 || *clock >= *next) {
            *next = *clock + 1000 / VIDEO_FPS;
            frames.push((frame, *clock));
        }
        *clock = clock.saturating_add(delay.max(10));
    }
    if bytes.starts_with(b"GIF8") || bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let cursor = std::io::Cursor::new(bytes);
        let decoded = if bytes.starts_with(b"GIF8") {
            image::codecs::gif::GifDecoder::new(cursor)
                .ok()?
                .into_frames()
        } else {
            let decoder = image::codecs::png::PngDecoder::new(cursor).ok()?;
            if !decoder.is_apng().ok()? {
                return None;
            }
            decoder.apng().ok()?.into_frames()
        };
        for frame in decoded.take(2000) {
            let frame = frame.ok()?;
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            let delay = numerator / denominator.max(1);
            push(
                frame.into_buffer(),
                delay,
                &mut frames,
                &mut clock,
                &mut next,
            );
            if clock > limit && frames.len() > 1 {
                break;
            }
        }
    } else {
        // Animated WebP: a frame's timestamp is when it stops showing.
        let decoder = webp_animation::Decoder::new(bytes).ok()?;
        let (width, height) = decoder.dimensions();
        if width > 4096 || height > 4096 {
            return None;
        }
        let mut previous = 0u32;
        for frame in decoder.into_iter().take(2000) {
            let until = u32::try_from(frame.timestamp()).unwrap_or(previous);
            let delay = until.saturating_sub(previous).max(10);
            previous = until;
            let image = image::RgbaImage::from_raw(width, height, frame.data().to_vec())?;
            push(image, delay, &mut frames, &mut clock, &mut next);
            if clock > limit && frames.len() > 1 {
                break;
            }
        }
        clock = clock.max(previous);
    }
    (frames.len() > 1).then_some((frames, clock))
}

/// [`video_frames`] for an animated picture.
fn image_frames(source: &Path, crop: StickerCrop) -> Option<(Vec<(image::RgbaImage, u32)>, u32)> {
    let bytes = animated_picture(source)?;
    let (frames, total) = picture_frames(&bytes, false)?;
    let frames = frames
        .into_iter()
        .map(|(frame, at)| (sticker_frame(&frame, crop), at))
        .collect();
    Some(trimmed_frames(frames, total))
}

/// [`video_poster`] for an animated picture.
fn image_poster(source: &Path) -> Option<(Vec<u8>, u32, u32, f32)> {
    let bytes = animated_picture(source)?;
    let (frames, total) = picture_frames(&bytes, true)?;
    let first = &frames.first()?.0;
    let (width, height) = first.dimensions();
    Some((poster_png(first)?, width, height, total as f32 / 1000.0))
}

/// A frame as a poster PNG, no side longer than 1024 pixels.
fn poster_png(frame: &image::RgbaImage) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    let frame = if frame.width().max(frame.height()) > 1024 {
        let scale = 1024.0 / f64::from(frame.width().max(frame.height()));
        image::imageops::resize(
            frame,
            (f64::from(frame.width()) * scale).round().max(1.0) as u32,
            (f64::from(frame.height()) * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        frame.clone()
    };
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &frame,
            frame.width(),
            frame.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(png)
}

/// What an MP4/MOV video track says about itself.
struct Mp4Track {
    id: u32,
    timescale: u64,
    shift: u64,
    turns: u8,
    width: u32,
    height: u32,
    seconds: f32,
    count: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

fn mp4_track(
    source: &Path,
) -> Option<(mp4::Mp4Reader<std::io::BufReader<std::fs::File>>, Mp4Track)> {
    let file = std::fs::File::open(source).ok()?;
    let size = file.metadata().ok()?.len();
    let mp4 = mp4::Mp4Reader::read_header(std::io::BufReader::new(file), size).ok()?;
    let track = mp4
        .tracks()
        .values()
        .find(|track| track.track_type().ok() == Some(mp4::TrackType::Video))?;
    let matrix = &track.trak.tkhd.matrix;
    let turns = match (
        matrix.a.signum(),
        matrix.b.signum(),
        matrix.c.signum(),
        matrix.d.signum(),
    ) {
        (0, 1, -1, 0) => 1,
        (-1, 0, 0, -1) => 2,
        (0, -1, 1, 0) => 3,
        _ => 0,
    };
    let (mut width, mut height) = (u32::from(track.width()), u32::from(track.height()));
    if turns % 2 == 1 {
        std::mem::swap(&mut width, &mut height);
    }
    if width == 0 || height == 0 || width.max(height) > 4096 {
        return None;
    }
    let info = Mp4Track {
        id: track.track_id(),
        timescale: u64::from(track.timescale().max(1)),
        shift: crate::animation::edit_shift(track),
        turns,
        width,
        height,
        seconds: track.duration().as_secs_f32(),
        count: track.sample_count(),
        sps: track.sequence_parameter_set().ok()?.to_vec(),
        pps: track.picture_parameter_set().ok()?.to_vec(),
    };
    Some((mp4, info))
}

/// Decoded MP4 frames in showing order with their start times, turned
/// upright. Feeding stops a second past the limit (a frame shown before
/// it can decode after frames shown later), then the decoder is flushed
/// so those last frames still come out; nothing past the limit is kept
/// by the caller. With `poster`, only the first frames are decoded.
fn mp4_decoded(
    source: &Path,
    poster: bool,
    crop: Option<StickerCrop>,
) -> Option<(Vec<(image::RgbaImage, u32)>, Mp4Track)> {
    use openh264::formats::YUVSource;
    let (mut mp4, info) = mp4_track(source)?;
    let mut decoder = openh264::decoder::Decoder::with_api_config(
        openh264::OpenH264API::from_source(),
        openh264::decoder::DecoderConfig::new()
            .flush_after_decode(openh264::decoder::Flush::NoFlush),
    )
    .ok()?;
    let mut parameters = Vec::new();
    crate::animation::push_annex_b(&mut parameters, &info.sps);
    crate::animation::push_annex_b(&mut parameters, &info.pps);
    let _ = decoder.decode(&parameters);
    // Presentation times of the samples fed, smallest first: H.264 gives
    // frames back in showing order, so each output takes the smallest
    // time still waiting.
    let mut times = std::collections::BinaryHeap::new();
    let limit_ticks = info.shift + (VIDEO_SECONDS as u64 + 1) * info.timescale;
    let mut frames: Vec<(image::RgbaImage, u32)> = Vec::new();
    let mut first_at: Option<u32> = None;
    let mut next = 0u32;
    let mut take = |yuv: &openh264::decoder::DecodedYUV<'_>,
                    times: &mut std::collections::BinaryHeap<std::cmp::Reverse<i64>>,
                    frames: &mut Vec<(image::RgbaImage, u32)>| {
        let ticks = times.pop().map_or(0, |std::cmp::Reverse(ticks)| ticks);
        let at = ((ticks - info.shift as i64).max(0) as u64 * 1000 / info.timescale) as u32;
        if crop.is_some() {
            // Only the frames the sticker keeps are converted and held:
            // the first five seconds, at the sticker frame rate (the
            // first two always, so a very short video stays animated).
            let first = *first_at.get_or_insert(at);
            let shown = at.saturating_sub(first);
            if shown >= (VIDEO_SECONDS * 1000.0) as u32 || (frames.len() >= 2 && shown < next) {
                return;
            }
            next = shown + 1000 / VIDEO_FPS;
        }
        let (width, height) = yuv.dimensions();
        if width == 0 || height == 0 {
            return;
        }
        let mut rgba = vec![0u8; width * height * 4];
        yuv.write_rgba8(&mut rgba);
        let Some(mut image) = image::RgbaImage::from_raw(width as u32, height as u32, rgba) else {
            return;
        };
        image = match info.turns {
            1 => image::imageops::rotate90(&image),
            2 => image::imageops::rotate180(&image),
            3 => image::imageops::rotate270(&image),
            _ => image,
        };
        let image = match crop {
            Some(crop) => sticker_frame(&image, crop),
            None => image,
        };
        frames.push((image, at));
    };
    for sample_id in 1..=info.count.min(4000) {
        let Ok(Some(sample)) = mp4.read_sample(info.id, sample_id) else {
            break;
        };
        if sample.start_time > limit_ticks && !poster {
            break;
        }
        if poster && frames.len() >= 30 {
            break;
        }
        times.push(std::cmp::Reverse(
            sample.start_time as i64 + i64::from(sample.rendering_offset),
        ));
        let mut annex_b = Vec::with_capacity(sample.bytes.len() + 16);
        crate::animation::avcc_to_annex_b(&mut annex_b, &sample.bytes);
        if let Ok(Some(yuv)) = decoder.decode(&annex_b) {
            take(&yuv, &mut times, &mut frames);
        }
        if poster && frames.last().is_some_and(|(_, at)| *at >= 400) {
            break;
        }
    }
    if let Ok(rest) = decoder.flush_remaining() {
        for yuv in &rest {
            take(yuv, &mut times, &mut frames);
        }
    }
    (!frames.is_empty()).then_some((frames, info))
}

/// [`video_frames`] for an H.264 MP4/MOV.
fn mp4_frames(source: &Path, crop: StickerCrop) -> Option<(Vec<(image::RgbaImage, u32)>, u32)> {
    let (frames, info) = mp4_decoded(source, false, Some(crop))?;
    Some(trimmed_frames(frames, (info.seconds * 1000.0) as u32))
}

/// [`video_poster`] for an H.264 MP4/MOV: a frame about half a second in,
/// since openings are often black.
fn mp4_poster(source: &Path) -> Option<(Vec<u8>, u32, u32, f32)> {
    let (frames, info) = mp4_decoded(source, true, None)?;
    let frame = &frames.last()?.0;
    Some((poster_png(frame)?, info.width, info.height, info.seconds))
}

/// [`video_frames`] through `ffmpeg`, for the containers and codecs not
/// read in-process. The crop and the five-second cut are ffmpeg's, frame
/// accurate because the output is re-encoded.
fn video_frames_ffmpeg(
    source: &Path,
    crop: StickerCrop,
) -> Option<(Vec<(image::RgbaImage, u32)>, u32)> {
    if !ffmpeg_present() {
        return None;
    }
    let (width, height, seconds) = probe_video(source)?;
    let crop = crop.clamped(width, height);
    let filter = format!(
        "fps={VIDEO_FPS},crop={}:{}:{}:{},scale={SIDE}:{SIDE}",
        crop.side, crop.side, crop.x, crop.y
    );
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(source)
        .args([
            "-an",
            "-t",
            &VIDEO_SECONDS.to_string(),
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let frame_bytes = (SIDE * SIDE * 4) as usize;
    let frames: Vec<(image::RgbaImage, u32)> = output
        .stdout
        .chunks_exact(frame_bytes)
        .enumerate()
        .filter_map(|(index, chunk)| {
            let at = (index as u32 * 1000) / VIDEO_FPS;
            image::RgbaImage::from_raw(SIDE, SIDE, chunk.to_vec()).map(|frame| (frame, at))
        })
        .collect();
    if frames.is_empty() {
        return None;
    }
    let total = seconds
        .map(|seconds| (seconds * 1000.0) as u32)
        .unwrap_or_else(|| frames.len() as u32 * 1000 / VIDEO_FPS);
    Some(trimmed_frames(frames, total))
}

/// [`video_poster`] through `ffmpeg`.
fn video_poster_ffmpeg(source: &Path) -> Option<(Vec<u8>, u32, u32, f32)> {
    if !ffmpeg_present() {
        return None;
    }
    let (width, height, seconds) = probe_video(source)?;
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", "0.4", "-i"])
        .arg(source)
        .args([
            "-an",
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1024,iw)':-2",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    // A video shorter than the seek gives no frame; its first will do.
    let poster = if output.status.success() && !output.stdout.is_empty() {
        output.stdout
    } else {
        let retry = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(source)
            .args([
                "-an",
                "-frames:v",
                "1",
                "-vf",
                "scale='min(1024,iw)':-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "pipe:1",
            ])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !retry.status.success() || retry.stdout.is_empty() {
            return None;
        }
        retry.stdout
    };
    Some((poster, width, height, seconds.unwrap_or(0.0)))
}

/// A video's size as shown (rotation applied) and length, from `ffprobe`.
fn probe_video(source: &Path) -> Option<(u32, u32, Option<f32>)> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,duration:stream_side_data=rotation",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(source)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(str::trim)
    };
    let (mut width, mut height) = (
        field("width")?.parse::<u32>().ok()?,
        field("height")?.parse::<u32>().ok()?,
    );
    if width == 0 || height == 0 {
        return None;
    }
    let rotation: i32 = field("rotation")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    if rotation % 180 != 0 {
        std::mem::swap(&mut width, &mut height);
    }
    let seconds = field("duration")
        .and_then(|value| value.parse::<f32>().ok())
        .or_else(|| probe_seconds(source));
    Some((width, height, seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, see_through: bool) -> Vec<u8> {
        use image::ImageEncoder;
        let picture = image::RgbaImage::from_fn(width, height, |x, _| {
            let alpha = if see_through && x < width / 2 { 0 } else { 255 };
            image::Rgba([200, (x % 256) as u8, 40, alpha])
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&picture, width, height, image::ExtendedColorType::Rgba8)
            .expect("encodes");
        bytes
    }

    #[test]
    fn a_picture_becomes_a_still_512_pixel_sticker_with_its_emojis() {
        let source = png(800, 600, true);
        assert_eq!(inspect(&source).expect("reads"), (800, 600, true));
        let crop = StickerCrop::centered(800, 600);
        assert_eq!((crop.x, crop.y, crop.side), (100, 0, 600));
        let sticker = make(&source, crop, true, &["🎨".to_owned()]).expect("makes");
        assert!(sticker.len() <= LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&sticker)).expect("webp");
        assert!(!decoder.has_animation(), "a still sticker");
        let picture = image::load_from_memory(&sticker)
            .expect("decodes")
            .to_rgba8();
        assert_eq!(picture.dimensions(), (SIDE, SIDE));
        assert!(
            picture.get_pixel(5, 256)[3] < 16,
            "the see-through half stays"
        );
        assert_eq!(crate::sticker_meta::emojis(&sticker), vec!["🎨"]);
    }

    #[test]
    fn a_picture_with_a_sound_becomes_an_animated_sticker() {
        // Phones do not play an audio sticker whose picture is still.
        let source = png(64, 64, false);
        let sticker =
            make_for_sound(&source, StickerCrop::centered(64, 64), false, &[], 3.0).expect("makes");
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&sticker)).expect("webp");
        assert!(decoder.has_animation(), "animated for its sound");
        assert!(sticker.len() <= ANIMATED_LIMIT);
    }

    #[test]
    fn without_transparency_the_background_turns_white() {
        let source = png(64, 64, true);
        let sticker = make(&source, StickerCrop::centered(64, 64), false, &[]).expect("makes");
        let picture = image::load_from_memory(&sticker)
            .expect("decodes")
            .to_rgba8();
        let corner = picture.get_pixel(5, 256);
        assert_eq!(corner[3], 255);
        assert!(corner[0] > 240 && corner[1] > 240 && corner[2] > 240);
        assert!(!inspect(&png(8, 8, false)).expect("reads").2);
    }

    /// A 16-bit mono WAV of a tone, `seconds` long.
    fn wav(seconds: f32) -> Vec<u8> {
        let rate = 44_100u32;
        let count = (rate as f32 * seconds) as usize;
        let mut bytes = Vec::new();
        let data = (count * 2) as u32;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data.to_le_bytes());
        for index in 0..count {
            let sample = (index as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            bytes.extend_from_slice(&((sample * 32767.0) as i16).to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_long_sound_is_trimmed_to_ten_seconds_not_cut_short() {
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("song.wav");
        std::fs::write(&source, wav(12.0)).expect("writes");
        let sound = make_sound(&source, dir.path()).expect("makes");
        assert!((sound.seconds - 10.0).abs() < 0.05, "{}", sound.seconds);
        let from = sound.trimmed_from.expect("trimmed");
        assert!((from - 12.0).abs() < 0.1, "{from}");
        let bytes = std::fs::read(&sound.path).expect("reads");
        assert!(bytes.starts_with(b"OggS"));
        let decoded = crate::voice::decode(&bytes).expect("decodes");
        let seconds = decoded.len() as f32 / crate::voice::RATE as f32;
        assert!((seconds - 10.0).abs() < 0.1, "{seconds}");
        // The cut fades instead of clicking: the last samples are quiet.
        let tail = decoded[decoded.len() - 100..]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(tail < 0.1, "{tail}");
    }

    #[test]
    fn a_short_sound_is_kept_whole() {
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("ding.wav");
        std::fs::write(&source, wav(2.0)).expect("writes");
        let sound = make_sound(&source, dir.path()).expect("makes");
        assert!((sound.seconds - 2.0).abs() < 0.05, "{}", sound.seconds);
        assert_eq!(sound.trimmed_from, None);
    }

    /// A GIF of `frames` pictures 100 ms apart, a square moving right.
    fn gif(frames: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let pictures = (0..frames).map(|index| {
                let mut picture =
                    image::RgbaImage::from_pixel(64, 48, image::Rgba([20, 20, 60, 255]));
                for y in 16..32 {
                    for x in (index as u32 % 48)..(index as u32 % 48) + 16 {
                        picture.put_pixel(x, y, image::Rgba([240, 200, 40, 255]));
                    }
                }
                image::Frame::from_parts(picture, 0, 0, image::Delay::from_numer_denom_ms(100, 1))
            });
            encoder.encode_frames(pictures).expect("encodes");
        }
        bytes
    }

    #[test]
    fn a_long_video_is_trimmed_to_five_seconds_at_its_own_speed() {
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("clip.gif");
        std::fs::write(&source, gif(70)).expect("writes");
        let (poster, width, height, seconds) =
            inspect_video(&source, dir.path()).expect("inspects");
        assert!(poster.exists());
        assert_eq!((width, height), (64, 48));
        assert!((seconds - 7.0).abs() < 0.1, "{seconds}");
        let sticker =
            make_video(&source, StickerCrop::centered(64, 48), &["🎬".to_owned()]).expect("makes");
        assert!(sticker.len() <= ANIMATED_LIMIT, "{}", sticker.len());
        let decoder = webp_animation::Decoder::new(&sticker).expect("webp");
        assert_eq!(decoder.dimensions(), (SIDE, SIDE));
        let stamps: Vec<i32> = decoder.into_iter().map(|frame| frame.timestamp()).collect();
        assert!(stamps.len() > 20, "{} frames", stamps.len());
        // The showing ends at five seconds: not the whole seven, and not
        // squeezed into less.
        let end = *stamps.last().expect("frames");
        assert!((4900..=5000).contains(&end), "ends at {end} ms");
        assert_eq!(crate::sticker_meta::emojis(&sticker), vec!["🎬"]);
    }

    #[test]
    fn a_short_video_keeps_its_own_length() {
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("clip.gif");
        std::fs::write(&source, gif(20)).expect("writes");
        let sticker = make_video(&source, StickerCrop::centered(64, 48), &[]).expect("makes");
        let decoder = webp_animation::Decoder::new(&sticker).expect("webp");
        let end = decoder
            .into_iter()
            .map(|frame| frame.timestamp())
            .last()
            .expect("frames");
        assert!((1900..=2000).contains(&end), "ends at {end} ms");
    }

    #[test]
    fn an_mp4_video_becomes_a_trimmed_sticker() {
        if !ffmpeg_present() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp");
        let source = dir.path().join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=7:size=320x240:rate=30",
                "-c:v",
                "libx264",
                "-bf",
                "2",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            // Skip when this ffmpeg lacks the encoder.
            return;
        }
        let (_, width, height, seconds) = inspect_video(&source, dir.path()).expect("inspects");
        assert_eq!((width, height), (320, 240));
        assert!((seconds - 7.0).abs() < 0.2, "{seconds}");
        let sticker = make_video(&source, StickerCrop::centered(320, 240), &[]).expect("makes");
        assert!(sticker.len() <= ANIMATED_LIMIT, "{}", sticker.len());
        let decoder = webp_animation::Decoder::new(&sticker).expect("webp");
        assert_eq!(decoder.dimensions(), (SIDE, SIDE));
        let stamps: Vec<i32> = decoder.into_iter().map(|frame| frame.timestamp()).collect();
        assert!(stamps.len() > 40, "{} frames", stamps.len());
        let end = *stamps.last().expect("frames");
        assert!((4900..=5000).contains(&end), "ends at {end} ms");
    }

    #[test]
    fn an_mp3_sound_and_a_webm_video_trim_the_same_way() {
        if !ffmpeg_present() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp");
        let song = dir.path().join("song.mp3");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=12",
                "-codec:a",
                "libmp3lame",
            ])
            .arg(&song)
            .status()
            .is_ok_and(|status| status.success());
        if made {
            let sound = make_sound(&song, dir.path()).expect("makes sound");
            assert!((sound.seconds - 10.0).abs() < 0.05, "{}", sound.seconds);
            let from = sound.trimmed_from.expect("trimmed");
            assert!((from - 12.0).abs() < 0.2, "{from}");
        }
        // WebM is not read in-process, so this is the ffmpeg path.
        let clip = dir.path().join("clip.webm");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=7:size=320x240:rate=30",
                "-c:v",
                "libvpx-vp9",
                "-b:v",
                "200k",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip)
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            return;
        }
        let (_, width, height, seconds) = inspect_video(&clip, dir.path()).expect("inspects");
        assert_eq!((width, height), (320, 240));
        assert!((seconds - 7.0).abs() < 0.2, "{seconds}");
        let sticker = make_video(&clip, StickerCrop::centered(320, 240), &[]).expect("makes");
        assert!(sticker.len() <= ANIMATED_LIMIT, "{}", sticker.len());
        let decoder = webp_animation::Decoder::new(&sticker).expect("webp");
        let end = decoder
            .into_iter()
            .map(|frame| frame.timestamp())
            .last()
            .expect("frames");
        assert!((4900..=5000).contains(&end), "ends at {end} ms");
    }
}
