//! Compiles translations and embeds the icon and version information in
//! Windows executables.
//!
//! The Windows icon is built here from the real logo artwork
//! (`assets/weapp-logo.png.b64`, the black ribbon W on the green tile),
//! not from the stale `packaging/windows/zapfast.ico`: the base64 is
//! decoded, the PNG is decoded, scaled to each icon size, re-encoded as
//! PNG, and packed as a multi-size PNG-in-ICO in `OUT_DIR`. No binary
//! icon needs to be committed or pushed, and the taskbar can never drift
//! from the logo the app itself shows. The small base64, DEFLATE and PNG
//! codecs below exist so the build needs no extra dependency for this.

use std::path::PathBuf;

fn main() {
    fastframe_i18n::build::compile_catalogs("assets/i18n");

    println!("cargo:rerun-if-changed=assets/weapp-logo.png.b64");
    // Built on every platform, so a broken logo fails the build here and
    // not only on the Windows release runner; only Windows embeds it.
    let icon = write_icon();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        match &icon {
            Some(path) => {
                resource.set_icon(&path.to_string_lossy());
            }
            None => {
                // The generated icon failed; the shipped one is stale but
                // an executable with the old mark beats one with none.
                println!("cargo:rerun-if-changed=packaging/windows/zapfast.ico");
                resource.set_icon("packaging/windows/zapfast.ico");
            }
        }
        resource
            .set("ProductName", "We-App")
            .set("FileDescription", "We-App")
            .set("OriginalFilename", "We-App.exe");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=Windows resources not embedded: {error}");
        }
    }
    let _ = icon;
}

/// Icon sizes Windows asks for, smallest to largest.
const ICON_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

/// Writes the multi-size `.ico` to `OUT_DIR` and returns its path.
fn write_icon() -> Option<PathBuf> {
    let text = std::fs::read_to_string("assets/weapp-logo.png.b64").ok()?;
    let png = base64_decode(&text)?;
    let (width, height, rgba) = png_decode(&png)?;
    // Each entry is a PNG: the original bytes at its own size, a scaled
    // re-encode at the rest.
    let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
    for size in ICON_SIZES {
        if size == width && size == height {
            entries.push((size, png.clone()));
        } else {
            let scaled = resize_rgba(&rgba, width, height, size);
            entries.push((size, png_encode(&scaled, size, size)));
        }
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR")?).join("weapp.ico");
    std::fs::write(&out, ico_encode(&entries)).ok()?;
    Some(out)
}

/// Packs PNG images as a PNG-in-ICO file.
fn ico_encode(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + entries.len() * 16;
    for (size, png) in entries {
        // A size byte of 0 means 256.
        ico.push(if *size >= 256 { 0 } else { *size as u8 });
        ico.push(if *size >= 256 { 0 } else { *size as u8 });
        ico.push(0); // palette colours
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += png.len();
    }
    for (_, png) in entries {
        ico.extend_from_slice(png);
    }
    ico
}

/// A small base64 decoder (whitespace ignored).
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut table = [255u8; 256];
    for (value, byte) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        table[*byte as usize] = value as u8;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = table[byte as usize];
        if value == 255 {
            continue;
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Area-weighted downscale of straight-alpha RGBA, averaged premultiplied
/// so transparent corners do not bleed their colour into the tile's edge.
fn resize_rgba(rgba: &[u8], width: u32, height: u32, size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        let (y0, y1) = (
            y as f64 * height as f64 / size as f64,
            (y + 1) as f64 * height as f64 / size as f64,
        );
        for x in 0..size {
            let (x0, x1) = (
                x as f64 * width as f64 / size as f64,
                (x + 1) as f64 * width as f64 / size as f64,
            );
            let mut sum = [0f64; 4];
            let mut area = 0f64;
            for sy in y0.floor() as u32..(y1.ceil() as u32).min(height) {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                for sx in x0.floor() as u32..(x1.ceil() as u32).min(width) {
                    let weight = wy * (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    let at = ((sy * width + sx) * 4) as usize;
                    let alpha = f64::from(rgba[at + 3]) / 255.0;
                    for channel in 0..3 {
                        sum[channel] += f64::from(rgba[at + channel]) * alpha * weight;
                    }
                    sum[3] += f64::from(rgba[at + 3]) * weight;
                    area += weight;
                }
            }
            let at = ((y * size + x) * 4) as usize;
            if area > 0.0 && sum[3] > 0.0 {
                for channel in 0..3 {
                    out[at + channel] =
                        (sum[channel] * 255.0 / sum[3]).round().clamp(0.0, 255.0) as u8;
                }
                out[at + 3] = (sum[3] / area).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Encodes RGBA as a PNG with stored (uncompressed) DEFLATE blocks: icon
/// entries are small, and stored blocks need no compressor.
fn png_encode(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width * 4 + 1) as usize * height as usize);
    for row in rgba.chunks_exact((width * 4) as usize) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut zlib = vec![0x78, 0x01]; // zlib header, stored blocks follow
    for (index, block) in raw.chunks(65_535).enumerate() {
        let last = (index + 1) * 65_535 >= raw.len();
        zlib.push(u8::from(last));
        zlib.extend_from_slice(&(block.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA, no interlace
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(png: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    png.extend_from_slice(name);
    png.extend_from_slice(data);
    let mut crc_data = name.to_vec();
    crc_data.extend_from_slice(data);
    png.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// Decodes an 8-bit RGB or RGBA PNG (the logo's shape) to RGBA.
fn png_decode(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if png.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let (mut width, mut height, mut channels) = (0u32, 0u32, 0usize);
    let mut idat = Vec::new();
    let mut at = 8;
    while at + 12 <= png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().ok()?) as usize;
        let name = &png[at + 4..at + 8];
        let data = png.get(at + 8..at + 8 + length)?;
        match name {
            b"IHDR" if data.len() >= 13 => {
                width = u32::from_be_bytes(data[0..4].try_into().ok()?);
                height = u32::from_be_bytes(data[4..8].try_into().ok()?);
                // 8-bit, RGB or RGBA, not interlaced: all the logo needs.
                if data[8] != 8 || data[12] != 0 {
                    return None;
                }
                channels = match data[9] {
                    2 => 3,
                    6 => 4,
                    _ => return None,
                };
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        at += 12 + length;
    }
    if width == 0 || height == 0 || channels == 0 {
        return None;
    }
    // zlib: two header bytes, a DEFLATE stream, then Adler-32 (unchecked;
    // the PNG chunks' own CRCs were the encoder's to write).
    let raw = inflate(idat.get(2..)?)?;
    let stride = width as usize * channels;
    if raw.len() < (stride + 1) * height as usize {
        return None;
    }
    // Undo each row's filter.
    let mut rows = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        let filter = raw[y * (stride + 1)];
        let row = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let left = if x >= channels {
                rows[y * stride + x - channels]
            } else {
                0
            };
            let up = if y > 0 { rows[(y - 1) * stride + x] } else { 0 };
            let up_left = if y > 0 && x >= channels {
                rows[(y - 1) * stride + x - channels]
            } else {
                0
            };
            let predictor = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => paeth(left, up, up_left),
                _ => return None,
            };
            rows[y * stride + x] = row[x].wrapping_add(predictor);
        }
    }
    if channels == 4 {
        return Some((width, height, rows));
    }
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in rows.chunks_exact(3) {
        rgba.extend_from_slice(pixel);
        rgba.push(255);
    }
    Some((width, height, rgba))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// DEFLATE (RFC 1951) decompression: stored, fixed-Huffman and
/// dynamic-Huffman blocks.
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    struct Bits<'a> {
        data: &'a [u8],
        at: usize,
        bit: u32,
    }
    impl Bits<'_> {
        fn take(&mut self, count: u32) -> Option<u32> {
            let mut value = 0;
            for shift in 0..count {
                let byte = *self.data.get(self.at)?;
                value |= u32::from((byte >> self.bit) & 1) << shift;
                self.bit += 1;
                if self.bit == 8 {
                    self.bit = 0;
                    self.at += 1;
                }
            }
            Some(value)
        }
    }
    /// A canonical Huffman code, decoded a bit at a time.
    struct Huffman {
        /// Symbols sorted by (code length, symbol), with each length's count.
        counts: [u16; 16],
        symbols: Vec<u16>,
    }
    impl Huffman {
        fn new(lengths: &[u8]) -> Self {
            let mut counts = [0u16; 16];
            for &length in lengths {
                counts[length as usize] += 1;
            }
            counts[0] = 0;
            let mut offsets = [0u16; 16];
            for length in 1..15 {
                offsets[length + 1] = offsets[length] + counts[length];
            }
            let mut symbols = vec![0u16; lengths.iter().filter(|&&l| l > 0).count()];
            for (symbol, &length) in lengths.iter().enumerate() {
                if length > 0 {
                    symbols[offsets[length as usize] as usize] = symbol as u16;
                    offsets[length as usize] += 1;
                }
            }
            Self { counts, symbols }
        }
        fn decode(&self, bits: &mut Bits) -> Option<u16> {
            let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
            for length in 1..16 {
                code |= bits.take(1)? as i32;
                let count = i32::from(self.counts[length]);
                if code - first < count {
                    return self.symbols.get((index + code - first) as usize).copied();
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            None
        }
    }
    const LENGTH_BASE: [u32; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LENGTH_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u32; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12_289, 16_385, 24_577,
    ];
    const DIST_EXTRA: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let mut bits = Bits {
        data,
        at: 0,
        bit: 0,
    };
    let mut out = Vec::new();
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                // Stored: skip to a byte boundary, then copy LEN bytes.
                if bits.bit != 0 {
                    bits.bit = 0;
                    bits.at += 1;
                }
                let length =
                    u16::from_le_bytes([*bits.data.get(bits.at)?, *bits.data.get(bits.at + 1)?])
                        as usize;
                bits.at += 4; // LEN and its complement
                out.extend_from_slice(bits.data.get(bits.at..bits.at + length)?);
                bits.at += length;
            }
            kind @ (1 | 2) => {
                let (literals, distances) = if kind == 1 {
                    let mut lengths = [8u8; 288];
                    lengths[144..256].fill(9);
                    lengths[256..280].fill(7);
                    (Huffman::new(&lengths), Huffman::new(&[5u8; 30]))
                } else {
                    let literal_count = bits.take(5)? as usize + 257;
                    let distance_count = bits.take(5)? as usize + 1;
                    let code_count = bits.take(4)? as usize + 4;
                    const ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut code_lengths = [0u8; 19];
                    for &at in ORDER.iter().take(code_count) {
                        code_lengths[at] = bits.take(3)? as u8;
                    }
                    let code = Huffman::new(&code_lengths);
                    let mut lengths = vec![0u8; literal_count + distance_count];
                    let mut at = 0;
                    while at < lengths.len() {
                        match code.decode(&mut bits)? {
                            symbol @ 0..=15 => {
                                lengths[at] = symbol as u8;
                                at += 1;
                            }
                            16 => {
                                let repeat = bits.take(2)? as usize + 3;
                                let previous = *lengths.get(at.checked_sub(1)?)?;
                                for _ in 0..repeat {
                                    *lengths.get_mut(at)? = previous;
                                    at += 1;
                                }
                            }
                            17 => at += bits.take(3)? as usize + 3,
                            18 => at += bits.take(7)? as usize + 11,
                            _ => return None,
                        }
                    }
                    if at > lengths.len() {
                        return None;
                    }
                    (
                        Huffman::new(&lengths[..literal_count]),
                        Huffman::new(&lengths[literal_count..]),
                    )
                };
                loop {
                    match literals.decode(&mut bits)? {
                        symbol @ 0..=255 => out.push(symbol as u8),
                        256 => break,
                        symbol @ 257..=285 => {
                            let index = (symbol - 257) as usize;
                            let length = LENGTH_BASE[index] + bits.take(LENGTH_EXTRA[index])?;
                            let distance_symbol = distances.decode(&mut bits)? as usize;
                            if distance_symbol >= DIST_BASE.len() {
                                return None;
                            }
                            let distance = DIST_BASE[distance_symbol]
                                + bits.take(DIST_EXTRA[distance_symbol])?;
                            let start = out.len().checked_sub(distance as usize)?;
                            for at in start..start + length as usize {
                                let byte = *out.get(at)?;
                                out.push(byte);
                            }
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
        if last {
            return Some(out);
        }
    }
}
