//! Image decoding. All decoders are pure Rust; output is sRGB RGBA8.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use image::{AnimationDecoder, DynamicImage, ImageDecoder, Limits};

pub const MAX_PIXELS: u64 = 160_000_000;
pub const MAX_FRAMES: usize = 2000;
/// Cap on retained decoded animation frames; beyond this the
/// animation is truncated rather than pinning unbounded memory.
pub const MAX_TOTAL_FRAME_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Display duration; 0 for a still image.
    pub delay_ms: u32,
}

#[derive(Clone)]
pub struct DecodedPage {
    pub frames: Vec<Frame>,
}

impl DecodedPage {
    pub fn width(&self) -> u32 {
        self.frames.first().map_or(0, |f| f.width)
    }
    pub fn height(&self) -> u32 {
        self.frames.first().map_or(0, |f| f.height)
    }
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
    pub fn loop_duration_ms(&self) -> u64 {
        self.frames
            .iter()
            .map(|f| u64::from(f.delay_ms.max(1)))
            .sum()
    }
    pub fn byte_len(&self) -> usize {
        self.frames.iter().map(|f| f.rgba.len()).sum()
    }
    /// Frame to show `elapsed_ms` after the page became current.
    pub fn frame_at(&self, elapsed_ms: u64) -> usize {
        if self.frames.len() <= 1 {
            return 0;
        }
        let total = self.loop_duration_ms().max(1);
        let mut t = elapsed_ms % total;
        for (i, f) in self.frames.iter().enumerate() {
            let d = u64::from(f.delay_ms.max(1));
            if t < d {
                return i;
            }
            t -= d;
        }
        self.frames.len() - 1
    }
}

fn check_pixels(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("image dimensions {w}x{h} exceed limits"));
    }
    Ok(())
}

fn limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(65_535);
    l.max_image_height = Some(65_535);
    l.max_alloc = Some((MAX_PIXELS * 8) as u64);
    l
}

fn clamp_delay(ms: u64) -> u32 {
    // Many encoders write 0/10ms delays meaning "as fast as possible";
    // browsers clamp those to 100ms.
    if ms < 20 { 100 } else { ms.min(60_000) as u32 }
}

fn collect_frames<'a, D: AnimationDecoder<'a>>(dec: D) -> Result<Vec<Frame>, String> {
    let mut frames = Vec::new();
    let mut total = 0usize;
    for frame in dec.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let (num, den) = frame.delay().numer_denom_ms();
        let delay = if den == 0 {
            100
        } else {
            u64::from(num) / u64::from(den)
        };
        let buf = frame.into_buffer();
        let (w, h) = (buf.width(), buf.height());
        check_pixels(w, h)?;
        let rgba = buf.into_raw();
        total += rgba.len();
        if total > MAX_TOTAL_FRAME_BYTES || frames.len() >= MAX_FRAMES {
            break;
        }
        frames.push(Frame {
            width: w,
            height: h,
            rgba,
            delay_ms: clamp_delay(delay),
        });
    }
    if frames.is_empty() {
        return Err("no frames decoded".into());
    }
    if frames.len() == 1 {
        frames[0].delay_ms = 0;
    }
    Ok(frames)
}

fn still<D: ImageDecoder>(mut dec: D) -> Result<Vec<Frame>, String> {
    let (w, h) = dec.dimensions();
    check_pixels(w, h)?;
    let orientation = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    // Avoid a full-frame copy when the decoder already produced RGBA8.
    let rgba = match img {
        DynamicImage::ImageRgba8(buf) => buf,
        other => other.to_rgba8(),
    };
    let (w, h) = (rgba.width(), rgba.height());
    Ok(vec![Frame {
        width: w,
        height: h,
        rgba: rgba.into_raw(),
        delay_ms: 0,
    }])
}

fn decode_image_crate(bytes: &[u8], ext: &str) -> Result<Vec<Frame>, String> {
    let cursor = || Cursor::new(bytes);
    match ext {
        "gif" => {
            let mut dec =
                image::codecs::gif::GifDecoder::new(cursor()).map_err(|e| e.to_string())?;
            dec.set_limits(limits()).map_err(|e| e.to_string())?;
            collect_frames(dec)
        }
        "webp" => {
            let mut dec =
                image::codecs::webp::WebPDecoder::new(cursor()).map_err(|e| e.to_string())?;
            dec.set_limits(limits()).map_err(|e| e.to_string())?;
            if dec.has_animation() {
                collect_frames(dec)
            } else {
                still(dec)
            }
        }
        "png" => {
            let dec = image::codecs::png::PngDecoder::with_limits(cursor(), limits())
                .map_err(|e| e.to_string())?;
            if dec.is_apng().unwrap_or(false) {
                let apng = dec.apng().map_err(|e| e.to_string())?;
                collect_frames(apng)
            } else {
                still(dec)
            }
        }
        "jpg" | "jpeg" | "jfif" => {
            let mut dec =
                image::codecs::jpeg::JpegDecoder::new(cursor()).map_err(|e| e.to_string())?;
            dec.set_limits(limits()).map_err(|e| e.to_string())?;
            still(dec)
        }
        "bmp" | "dib" => {
            let mut dec =
                image::codecs::bmp::BmpDecoder::new(cursor()).map_err(|e| e.to_string())?;
            dec.set_limits(limits()).map_err(|e| e.to_string())?;
            still(dec)
        }
        "tga" => {
            let mut dec =
                image::codecs::tga::TgaDecoder::new(cursor()).map_err(|e| e.to_string())?;
            dec.set_limits(limits()).map_err(|e| e.to_string())?;
            still(dec)
        }
        _ => Err(format!("unsupported image format: {ext}")),
    }
}

fn decode_avif(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    use avif_decode::Image;
    let img = avif_decode::Decoder::from_avif(bytes)
        .and_then(|d| d.to_image())
        .map_err(|e| e.to_string())?;
    fn convert<T, F: Fn(T) -> [u8; 4]>(
        img: impl FnOnce() -> (Vec<T>, usize, usize),
        f: F,
    ) -> Result<Vec<Frame>, String> {
        let (buf, w, h) = img();
        check_pixels(w as u32, h as u32)?;
        let mut rgba = Vec::with_capacity(buf.len() * 4);
        for px in buf {
            rgba.extend_from_slice(&f(px));
        }
        Ok(vec![Frame {
            width: w as u32,
            height: h as u32,
            rgba,
            delay_ms: 0,
        }])
    }
    match img {
        Image::Rgb8(v) => convert(|| v.into_contiguous_buf(), |p| [p.r, p.g, p.b, 255]),
        Image::Rgba8(v) => convert(|| v.into_contiguous_buf(), |p| [p.r, p.g, p.b, p.a]),
        Image::Rgb16(v) => convert(
            || v.into_contiguous_buf(),
            |p| [(p.r >> 8) as u8, (p.g >> 8) as u8, (p.b >> 8) as u8, 255],
        ),
        Image::Rgba16(v) => convert(
            || v.into_contiguous_buf(),
            |p| {
                [
                    (p.r >> 8) as u8,
                    (p.g >> 8) as u8,
                    (p.b >> 8) as u8,
                    (p.a >> 8) as u8,
                ]
            },
        ),
        Image::Gray8(v) => convert(
            || v.into_contiguous_buf(),
            |p| {
                let g = p.value();
                [g, g, g, 255]
            },
        ),
        Image::Gray16(v) => convert(
            || v.into_contiguous_buf(),
            |p| {
                let g = (p.value() >> 8) as u8;
                [g, g, g, 255]
            },
        ),
    }
}

fn decode_jxl(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    use jxl::api::{Event, JxlDecoder, JxlDecoderOptions, JxlOutputBuffer, JxlPixelFormat};

    let mut options = JxlDecoderOptions::default();
    options.sample_limit = Some((MAX_PIXELS * 4) as usize);
    let mut decoder = JxlDecoder::new(options);
    let mut input: &[u8] = bytes;
    let mut frames: Vec<Frame> = Vec::new();
    let mut total = 0usize;
    let mut size: Option<(usize, usize)> = None;
    let mut pending_duration_ms = 0.0f64;

    loop {
        // Provide an output buffer once dimensions are known.
        let mut buf: Vec<u8> = match size {
            Some((w, h)) => vec![0u8; w * h * 4],
            None => Vec::new(),
        };
        let event = {
            let mut buffers: Vec<JxlOutputBuffer<'_>> = match size {
                Some((w, h)) => vec![JxlOutputBuffer::new(&mut buf, h, w * 4)],
                None => Vec::new(),
            };
            let bufs = if buffers.is_empty() {
                None
            } else {
                Some(buffers.as_mut_slice())
            };
            decoder
                .process(&mut input, bufs, None)
                .map_err(|e| e.to_string())?
        };
        match event {
            Event::NeedMoreInput { .. } => return Err("truncated JPEG XL data".into()),
            Event::BasicInfo => {
                let info = decoder.basic_info().ok_or("missing JPEG XL info")?;
                check_pixels(info.size.0 as u32, info.size.1 as u32)?;
                size = Some(info.size);
                let extra_channels = info.extra_channels.len();
                decoder
                    .set_pixel_format(JxlPixelFormat::rgba8(extra_channels))
                    .map_err(|e| e.to_string())?;
            }
            Event::FrameHeader => {
                if let Some(header) = decoder.frame_header() {
                    pending_duration_ms = header.duration.unwrap_or(0.0) * 1000.0;
                }
            }
            Event::FrameComplete { has_more_frames } => {
                let (w, h) = size.ok_or("JPEG XL frame before info")?;
                total += buf.len();
                if total <= MAX_TOTAL_FRAME_BYTES && frames.len() < MAX_FRAMES {
                    frames.push(Frame {
                        width: w as u32,
                        height: h as u32,
                        rgba: buf,
                        delay_ms: clamp_delay(pending_duration_ms.max(0.0) as u64),
                    });
                }
                if !has_more_frames {
                    break;
                }
            }
            Event::Complete => break,
        }
    }
    if frames.is_empty() {
        return Err("no JPEG XL frames decoded".into());
    }
    if frames.len() == 1 {
        frames[0].delay_ms = 0;
    }
    Ok(frames)
}

/// Sniff the format from magic bytes; falls back to the extension hint.
pub fn sniff_ext(bytes: &[u8], hint: &str) -> String {
    let starts = |pat: &[u8]| bytes.starts_with(pat);
    if starts(&[0xFF, 0xD8]) {
        "jpg".into()
    } else if starts(b"\x89PNG\r\n\x1a\n") {
        "png".into()
    } else if starts(b"GIF8") {
        "gif".into()
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp".into()
    } else if starts(&[0xFF, 0x0A])
        || starts(&[
            0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
        ])
    {
        "jxl".into()
    } else if bytes.len() > 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" || brand == b"mif1" || brand == b"mif2" {
            "avif".into()
        } else {
            hint.to_ascii_lowercase()
        }
    } else if starts(b"BM") {
        "bmp".into()
    } else {
        hint.to_ascii_lowercase()
    }
}

/// Decode one page. Panics inside a decoder are caught and reported.
pub fn decode_page(bytes: &[u8], ext_hint: &str) -> Result<DecodedPage, String> {
    let ext = sniff_ext(bytes, ext_hint);
    let result = catch_unwind(AssertUnwindSafe(|| match ext.as_str() {
        "jxl" => decode_jxl(bytes),
        "avif" => decode_avif(bytes),
        _ => decode_image_crate(bytes, &ext),
    }));
    match result {
        Ok(Ok(frames)) => Ok(DecodedPage { frames }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("decoder failed on this file".into()),
    }
}
