use std::io::{Cursor, Write};

use mezn_view::decode::decode_page;
use mezn_view::document::{archive_pages, open_path};

fn sample_rgba(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([(x * 16) as u8, (y * 16) as u8, 128, 255])
    })
}

fn encode(img: &image::RgbaImage, format: image::ImageFormat) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut buf, format)
        .unwrap();
    buf.into_inner()
}

#[test]
fn decode_dispatch_formats() {
    let img = sample_rgba(16, 12);
    for (format, ext) in [
        (image::ImageFormat::Png, "png"),
        (image::ImageFormat::Jpeg, "jpg"),
        (image::ImageFormat::WebP, "webp"),
        (image::ImageFormat::Bmp, "bmp"),
        (image::ImageFormat::Tga, "tga"),
        (image::ImageFormat::Gif, "gif"),
    ] {
        let bytes = encode(&img, format);
        let page = decode_page(&bytes, ext).unwrap_or_else(|e| panic!("{ext}: {e}"));
        assert_eq!((page.width(), page.height()), (16, 12), "{ext}");
        assert_eq!(page.frames.len(), 1, "{ext}");
    }
    // Magic bytes win over a wrong extension hint.
    let png = encode(&img, image::ImageFormat::Png);
    assert!(decode_page(&png, "jpg").is_ok());
    // Garbage is an error, not a crash.
    assert!(decode_page(b"not an image", "png").is_err());
}

#[test]
fn animated_gif_frames() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut buf);
        for shade in [40u8, 200] {
            let frame = image::Frame::from_parts(
                image::RgbaImage::from_pixel(8, 8, image::Rgba([shade, shade, shade, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(120, 1),
            );
            encoder.encode_frame(frame).unwrap();
        }
    }
    let page = decode_page(&buf.into_inner(), "gif").unwrap();
    assert_eq!(page.frames.len(), 2);
    assert!(page.is_animated());
    assert_eq!(page.frame_at(0), 0);
    assert_eq!(page.frame_at(130), 1);
    assert_eq!(page.frame_at(250), 0);
}

#[test]
fn cbz_listing_filters_and_sorts() {
    let dir = std::env::temp_dir().join(format!("mezn-view-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.cbz");
    let png = encode(&sample_rgba(4, 4), image::ImageFormat::Png);
    {
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for name in [
            "p10.png",
            "p2.png",
            "sub/p1.png",
            "__MACOSX/._p1.png",
            ".hidden.png",
            "ComicInfo.xml",
            "notes.txt",
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(&png).unwrap();
        }
        zip.finish().unwrap();
    }
    let pages = archive_pages(&path).unwrap();
    let names: Vec<String> = pages.iter().map(|p| p.name()).collect();
    assert_eq!(names, vec!["p2.png", "p10.png", "sub/p1.png"]);

    let (doc, start) = open_path(&path).unwrap();
    assert_eq!(start, 0);
    let bytes = doc.page_bytes(1).unwrap();
    assert!(decode_page(&bytes, "png").is_ok());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn folder_siblings_and_start_page() {
    let dir = std::env::temp_dir().join(format!("mezn-view-folder-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = encode(&sample_rgba(4, 4), image::ImageFormat::Png);
    for name in ["img10.png", "img2.png", "img1.png", "readme.txt"] {
        std::fs::write(dir.join(name), &png).unwrap();
    }
    let (doc, start) = open_path(&dir.join("img2.png")).unwrap();
    assert_eq!(doc.pages.len(), 3);
    assert_eq!(start, 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// Decodes sample files from $MEZN_SAMPLE_DIR (still.jxl, anim.jxl,
/// still.avif) when provided; used for local verification with
/// externally generated samples.
#[test]
#[ignore]
fn decode_external_samples() {
    let dir = std::env::var("MEZN_SAMPLE_DIR").expect("MEZN_SAMPLE_DIR not set");
    for (name, min_frames) in [("still.jxl", 1), ("anim.jxl", 2), ("still.avif", 1)] {
        let path = std::path::Path::new(&dir).join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let ext = name.rsplit('.').next().unwrap();
        let page = decode_page(&bytes, ext).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            page.frames.len() >= min_frames,
            "{name}: {} frames",
            page.frames.len()
        );
        assert!(page.width() > 0 && page.height() > 0, "{name}");
        println!(
            "{name}: {}x{} {} frames",
            page.width(),
            page.height(),
            page.frames.len()
        );
    }
}
