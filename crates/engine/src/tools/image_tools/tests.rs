use super::super::native_common::test_support::{call, call_err};
use crate::Engine;
use craft_anything_evidence::ErrorCode;
use craft_anything_testkit::temp_file;
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};
use std::path::PathBuf;

const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);
const NAVY: Rgba<u8> = Rgba([20, 30, 90, 255]);

fn engine() -> Engine {
    Engine::new(crate::testing::session())
}

fn png(img: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn save(name: &str, img: &RgbaImage) -> PathBuf {
    temp_file(name, &png(img))
}

/// A white page with a navy box at (`x`, `y`).
fn boxed(x: u32, y: u32) -> RgbaImage {
    RgbaImage::from_fn(200, 120, |px, py| if (x..x + 40).contains(&px) && (y..y + 30).contains(&py) { NAVY } else { WHITE })
}

fn gradient(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 255 / w.max(1)) as u8, (y * 255 / h.max(1)) as u8, 128, 255]))
}

fn has_lim(v: &Value, code: &str) -> bool {
    v["limitations"].as_array().unwrap().iter().any(|l| l["code"] == code)
}

fn health(v: &Value) -> Vec<String> {
    v["result"]["health"].as_array().unwrap().iter().map(|h| h["code"].as_str().unwrap().to_string()).collect()
}

#[test]
fn inspect_reports_size_alpha_hashes_and_emptiness() {
    let e = engine();
    let g = call(&e, "image_inspect", json!({"path": save("g.png", &gradient(64, 48))}));
    let r = &g["result"];
    assert_eq!((r["format"].as_str(), r["width"].as_u64(), r["height"].as_u64()), (Some("png"), Some(64), Some(48)));
    assert_eq!(r["alpha_used"], false);
    assert_eq!(r["hashes"]["phash"].as_str().unwrap().len(), 16);
    assert!(health(&g).is_empty(), "{:?}", health(&g));

    let mut see_through = gradient(64, 48);
    see_through.put_pixel(3, 3, Rgba([0, 0, 0, 0]));
    assert_eq!(call(&e, "image_inspect", json!({"path": save("a.png", &see_through)}))["result"]["alpha_used"], true);

    let flat = call(&e, "image_inspect", json!({"path": save("flat.png", &RgbaImage::from_pixel(50, 50, WHITE))}));
    assert!(health(&flat).contains(&"mostly_empty".to_string()));
    let one = call(&e, "image_inspect", json!({"path": save("one.png", &RgbaImage::from_pixel(1, 1, NAVY))}));
    assert_eq!((one["result"]["width"].as_u64(), one["result"]["height"].as_u64()), (Some(1), Some(1)));
}

#[test]
fn inspect_counts_gif_frames_and_durations() {
    use image::codecs::gif::GifEncoder;
    let mut bytes = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut bytes);
        let frames = (0..3).map(|i| image::Frame::from_parts(boxed(10 + i * 20, 10), 0, 0, image::Delay::from_numer_denom_ms(100, 1)));
        enc.encode_frames(frames).unwrap();
    }
    let v = call(&engine(), "image_inspect", json!({"path": temp_file("anim.gif", &bytes)}));
    let a = &v["result"]["animation"];
    assert_eq!((a["animated"].as_bool(), a["frames"].as_u64()), (Some(true), Some(3)));
    assert!(a["total_duration_ms"].as_f64().unwrap() > 0.0);
}

#[test]
fn inspect_flags_an_unapplied_orientation_and_never_reads_gps() {
    use image::ImageEncoder;
    let img = gradient(32, 24);
    let mut bytes = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut bytes);
    enc.set_exif_metadata(super::meta::sample_tiff()).unwrap();
    enc.write_image(&image::DynamicImage::ImageRgba8(img).to_rgb8(), 32, 24, image::ExtendedColorType::Rgb8).unwrap();
    let v = call(&engine(), "image_inspect", json!({"path": temp_file("photo.jpg", &bytes)}));
    assert!(health(&v).contains(&"orientation_not_applied".to_string()), "{v}");
    assert_eq!(v["result"]["exif"]["gps_present"], true);
    assert!(has_lim(&v, "gps_withheld"));
}

#[test]
fn hostile_pictures_are_refused_or_described_without_panicking() {
    let e = engine();
    // Cut in the middle of the pixel data: the header is read, the damage reported.
    let full = png(&gradient(64, 64));
    let cut = temp_file("cut.png", &full[..full.len() / 2]);
    let v = call(&e, "image_inspect", json!({"path": cut}));
    assert!(health(&v).contains(&"truncated".to_string()), "{:?}", health(&v));
    assert!(call_err(&e, "image_palette", json!({"path": cut})).code != ErrorCode::Internal);

    // A header claiming 100000×100000: described, never decoded.
    let mut huge = full[..33].to_vec();
    huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
    huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
    let crc = crc32(&huge[12..29]);
    huge[29..33].copy_from_slice(&crc.to_be_bytes());
    huge.extend_from_slice(&full[33..]);
    let huge = temp_file("huge.png", &huge);
    let v = call(&e, "image_inspect", json!({"path": huge}));
    assert!(health(&v).contains(&"huge_dimensions".to_string()));
    assert!(has_lim(&v, "pixels_not_decoded"));
    for tool in ["image_palette", "image_regions"] {
        assert_eq!(call_err(&e, tool, json!({"path": huge})).code, ErrorCode::OverLimit, "{tool}");
    }
    assert_eq!(call_err(&e, "image_compare", json!({"original": huge, "rebuilt": cut})).code, ErrorCode::OverLimit);

    for junk in [&b""[..], b"\x89PNG\r\n\x1a\n", b"GIF89a\x01", b"RIFF\x00\x00\x00\x00WEBPVP8 ", b"\xff\xd8\xff", b"not a picture"] {
        let p = temp_file("junk.bin", junk);
        for tool in ["image_inspect", "image_palette", "image_regions"] {
            let _ = e.call(tool, json!({"path": p}), crate::CallOptions::new(crate::Caller::Mcp));
        }
    }
    assert_eq!(call_err(&e, "image_inspect", json!({"path": "relative.png"})).code, ErrorCode::BadInput);
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for b in data {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

#[test]
fn a_thin_outline_round_a_tile_is_not_its_background() {
    // A dark tile with a one pixel lighter outline and a light mark in the middle.
    let tile = RgbaImage::from_fn(120, 120, |x, y| {
        if x == 0 || y == 0 || x == 119 || y == 119 {
            Rgba([60, 60, 70, 255])
        } else if (50..70).contains(&x) && (50..70).contains(&y) {
            Rgba([240, 240, 236, 255])
        } else {
            Rgba([13, 13, 18, 255])
        }
    });
    let v = call(&engine(), "image_palette", json!({"path": save("tile.png", &tile)}));
    assert_eq!(v["result"]["tokens"]["color.background"], "#0d0d12", "the area colour, not the outline");
}

#[test]
fn palette_finds_the_two_colours_and_their_roles() {
    let v = call(&engine(), "image_palette", json!({"path": save("two.png", &boxed(60, 40))}));
    let colours = v["result"]["colors"].as_array().unwrap();
    let hexes: Vec<&str> = colours.iter().map(|c| c["hex"].as_str().unwrap()).collect();
    assert_eq!(hexes, ["#ffffff", "#141e5a"], "only the two colours drawn");
    assert_eq!(colours[0]["role"], "background");
    assert_eq!(v["result"]["tokens"]["color.background"], "#ffffff");
    assert!(v["result"]["contrast"][0]["ratio"].as_f64().unwrap() > 7.0);
    // Two shades a viewer can't tell apart are one background colour, not two.
    let shaded = RgbaImage::from_fn(200, 120, |x, y| match boxed(60, 40).get_pixel(x, y) {
        p if *p == NAVY => NAVY,
        _ if x < 100 => WHITE,
        _ => Rgba([253, 253, 253, 255]),
    });
    let v = call(&engine(), "image_palette", json!({"path": save("shaded.png", &shaded)}));
    assert_eq!(v["result"]["colors"].as_array().unwrap().len(), 2, "{}", v["result"]["colors"]);
    // Deterministic: the same picture gives the same palette.
    assert_eq!(super::palette::hexes(&to_image(&gradient(40, 40)), 6), super::palette::hexes(&to_image(&gradient(40, 40)), 6));
}

fn to_image(img: &RgbaImage) -> crate::tools::web_common::Image {
    crate::tools::web_common::Image { width: img.width(), height: img.height(), rgba: img.as_raw().clone() }
}

#[test]
fn identical_pictures_are_fully_similar_with_no_regions() {
    let e = engine();
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (save("a.png", &boxed(60, 40)), save("b.png", &boxed(60, 40)));
    let v = call(&e, "image_compare", json!({"original": a, "rebuilt": b, "heatmap_directory": dir.path()}));
    assert_eq!(v["result"]["similarity"], 1.0);
    assert!(v["result"]["regions"].as_array().unwrap().is_empty());
    let heat = PathBuf::from(v["result"]["heatmap"].as_str().unwrap());
    assert!(heat.starts_with(dir.path()) && heat.is_file());
    // Outside a project with no folder named, nothing is written and it says so.
    assert!(has_lim(&call(&e, "image_compare", json!({"original": a, "rebuilt": b})), "heatmap_not_written"));
}

#[test]
fn a_moved_box_lowers_similarity_and_is_found_either_way_round() {
    let e = engine();
    let (a, b) = (save("orig.png", &boxed(60, 40)), save("moved.png", &boxed(72, 40)));
    let ab = call(&e, "image_compare", json!({"original": a, "rebuilt": b}));
    let ba = call(&e, "image_compare", json!({"original": b, "rebuilt": a}));
    let sim = ab["result"]["similarity"].as_f64().unwrap();
    assert!(sim < 1.0, "{sim}");
    assert_eq!(ab["result"]["similarity"], ba["result"]["similarity"], "symmetric");
    assert_eq!(ab["result"]["regions"], ba["result"]["regions"]);
    // Each changed strip (x 60..72 and 100..112, y 40..70) lies inside a listed region's box.
    let boxes: Vec<(u64, u64, u64, u64)> = ab["result"]["regions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let b = &r["in_original"];
            (b["x"].as_u64().unwrap(), b["y"].as_u64().unwrap(), b["width"].as_u64().unwrap(), b["height"].as_u64().unwrap())
        })
        .collect();
    for (x0, x1) in [(60, 72), (100, 112)] {
        assert!(boxes.iter().any(|(x, y, w, h)| *x <= x0 && x + w >= x1 && *y <= 40 && y + h >= 70), "{x0}: {boxes:?}");
    }
    // A bigger move is less alike.
    let far = call(&e, "image_compare", json!({"original": a, "rebuilt": save("far.png", &boxed(150, 80))}));
    assert!(far["result"]["similarity"].as_f64().unwrap() < sim);
}

#[test]
fn different_sizes_are_compared_by_one_stated_rule() {
    let e = engine();
    let (a, b) = (save("big.png", &gradient(200, 100)), save("small.png", &gradient(100, 50)));
    let ab = call(&e, "image_compare", json!({"original": a, "rebuilt": b}));
    let ba = call(&e, "image_compare", json!({"original": b, "rebuilt": a}));
    assert_eq!(ab["result"]["dimensions_match"], false);
    assert!(has_lim(&ab, "resized"));
    assert_eq!(ab["result"]["similarity"], ba["result"]["similarity"]);
    assert!(ab["result"]["similarity"].as_f64().unwrap() > 0.8, "same picture at half size: {}", ab["result"]["similarity"]);
}

#[test]
fn in_a_project_the_heatmap_goes_to_its_checks_folder() {
    use crate::inbox::InboxDir;
    use crate::workspace::{TargetRef, Workspace};
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "site", "A site", TargetRef::None).unwrap();
    let e = engine();
    e.session().ext.insert(std::sync::Arc::new(InboxDir(ws.inbox_dir())));
    let (a, b) = (save("a.png", &boxed(60, 40)), save("b.png", &boxed(70, 40)));
    let v = call(&e, "image_compare", json!({"original": a, "rebuilt": b}));
    let heat = PathBuf::from(v["result"]["heatmap"].as_str().unwrap());
    assert!(heat.starts_with(ws.checks_dir()) && heat.is_file(), "{}", heat.display());
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(call_err(&e, "image_compare", json!({"original": a, "rebuilt": b, "heatmap_directory": elsewhere.path()})).code, ErrorCode::BadInput);
}

#[test]
fn regions_find_the_blocks_their_order_and_columns() {
    // Two columns of three short "text lines" (thin strokes), under a full-width banner.
    let img = RgbaImage::from_fn(400, 300, |x, y| {
        let banner = (20..380).contains(&x) && (20..70).contains(&y);
        let line = |x0: u32| (x0..x0 + 150).contains(&x) && (100..250).contains(&y) && (y - 100) % 50 < 12 && x % 4 < 2;
        if banner || line(20) || line(230) { NAVY } else { WHITE }
    });
    let v = call(&engine(), "image_regions", json!({"path": save("layout.png", &img), "merge_px": 6}));
    let regions = v["result"]["regions"].as_array().unwrap();
    assert_eq!(regions.len(), 7, "{}", v["result"]);
    assert_eq!(v["result"]["grid"]["columns"].as_array().unwrap().len(), 2);
    let first = &regions[0];
    assert_eq!((first["reading_order"].as_u64(), first["box"]["width"].as_u64().unwrap() > 300), (Some(1), true), "the banner comes first");
    assert_eq!(first["likely_text"], false, "a filled banner isn't text");
    let lines: Vec<&Value> = regions.iter().skip(1).collect();
    assert!(lines.iter().all(|r| r["likely_text"] == true), "{lines:?}");
    // The left column is read before the right one.
    assert!(lines[..3].iter().all(|r| r["column"] == 1) && lines[3..].iter().all(|r| r["column"] == 2));
    assert!(v["result"]["grid"]["margins"]["left"].as_u64().unwrap() >= 15);

    let empty = call(&engine(), "image_regions", json!({"path": save("blank.png", &RgbaImage::from_pixel(80, 60, WHITE))}));
    assert!(empty["result"]["regions"].as_array().unwrap().is_empty());
}
