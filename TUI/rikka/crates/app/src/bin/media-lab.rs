//! Media contract acceptance bin. S1–S5 cover images, math, Mermaid, budgets
//! and the performance baseline so CI catches engine and `Artwork` drift.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use tui_cache::limits::{
    ARTIFACT_BYTES, ARTIFACT_ENTRY_BYTES, ARTIFACT_RESOLVED_BYTES, BLOB_BYTES, SOURCE_BYTES,
    SPILL_BYTES,
};
use tui_media::{
    Artwork, BLOB_CHUNK_BYTES, IMAGE_WORK_MAX_EDGE, MATH_RASTER_MAX_ROWS, MATH_TEXT_MAX_LINES,
    MAX_IMAGE_PIXELS, MERMAID_RASTER_MAX_ROWS, MediaTheme, PREVIEW_COLUMNS, PREVIEW_ROWS,
    THUMBNAIL_COLUMNS, THUMBNAIL_ROWS, asset,
    image::{ImageResolver, ImageSource, ImageSpec},
    math, mermaid, picture,
};
use tui_render::TERMINAL_ENCODE_BYTES;

const BENCH_ITERATIONS: usize = 20;
const BENCH_PERCENTILE: usize = 95;
const GRADIENT_PNG: &[u8] = include_bytes!("../../../mock-adapter/fixtures/gradient.png");

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("media-lab: {message}");
            ExitCode::FAILURE
        }
    }
}

fn describe(error: &tui_media::MediaError) -> String {
    if error.detail.is_empty() {
        error.code.to_owned()
    } else {
        format!("{}: {}", error.code, error.detail)
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--smoke") => smoke(),
        Some("--bench") => bench(),
        Some("--stats") | None => {
            stats();
            Ok(())
        }
        Some("-h" | "--help") => {
            println!("media-lab [--smoke|--bench|--stats]");
            Ok(())
        }
        Some(other) => Err(format!("unknown argument `{other}`")),
    }
}

fn stats() {
    println!("blob chunk: {BLOB_CHUNK_BYTES} bytes");
    println!("blob cache: {BLOB_BYTES} bytes");
    println!("source cache: {SOURCE_BYTES} bytes");
    println!("image resolved cache: {ARTIFACT_RESOLVED_BYTES} bytes (+ recent oversize)");
    println!(
        "built-in asset encoded: {} bytes",
        asset::ASSET_ENCODED_BYTES
    );
    for group in asset::groups() {
        println!(
            "built-in asset group: {group} ({} ids, sizes {:?}, {} encoded bytes)",
            asset::ids(group).count(),
            asset::sizes(group).unwrap_or_default(),
            asset::encoded_bytes(group)
        );
    }
    println!("terminal encode: {TERMINAL_ENCODE_BYTES} bytes");
    println!("artwork cache: {ARTIFACT_ENTRY_BYTES} bytes (artifact envelope {ARTIFACT_BYTES})");
    println!("artifact spill: {SPILL_BYTES} bytes (compressed)");
    println!("max image pixels: {MAX_IMAGE_PIXELS}");
    println!("image work max edge: {IMAGE_WORK_MAX_EDGE}");
    println!("thumbnail: {THUMBNAIL_COLUMNS}x{THUMBNAIL_ROWS}");
    println!("preview: {PREVIEW_COLUMNS}x{PREVIEW_ROWS}");
    println!("math text: {MATH_TEXT_MAX_LINES} lines");
    println!("math raster: {MATH_RASTER_MAX_ROWS} rows");
    println!(
        "mermaid: text unbounded, raster em-anchored, box capped at {MERMAID_RASTER_MAX_ROWS} rows"
    );
}

fn bench() -> Result<(), String> {
    bench_case("math-text", || {
        math::text::artwork(r"\frac{a+b}{c}", 80)
            .map(|_| ())
            .map_err(|error| describe(&error))
    })?;
    bench_case("math-raster", || {
        math::raster::render(r"\frac{a+b}{c}", 320, 192, MediaTheme::LIGHT)
            .map(|_| ())
            .map_err(|error| describe(&error))
    })?;
    bench_case("mermaid-text", || {
        mermaid::text::artwork("flowchart LR\n  A[Start] --> B[End]", 80)
            .map(|_| ())
            .map_err(|error| describe(&error))
    })?;
    bench_case("mermaid-raster", || {
        mermaid::raster::render(
            "flowchart LR\n  A[Start] --> B[End]",
            320,
            192,
            16,
            MediaTheme::LIGHT,
        )
        .map(|_| ())
        .map_err(|error| describe(&error))
    })?;
    bench_case("image-decode", || {
        picture::decode_working_copy(GRADIENT_PNG)
            .map(|_| ())
            .map_err(|error| describe(&error))
    })?;
    let working = picture::decode_working_copy(GRADIENT_PNG)
        .map_err(|error| format!("bench image: {}", describe(&error)))?;
    bench_case("image-thumbnail", || {
        picture::thumbnail(&working, 40, 24)
            .map(|_| ())
            .map_err(|error| describe(&error))
    })?;
    let pixels = Arc::new(tui_render::ImageSurface {
        width: 80,
        height: 32,
        rgba: vec![96; 80 * 32 * 4],
    });
    bench_case("sixel-encode", || {
        icy_sixel::SixelImage::from_rgba(pixels.rgba.clone(), 80, 32)
            .encode()
            .map(|_| ())
            .map_err(|error| error.to_string())
    })?;
    println!("MEDIA_BENCH ok");
    Ok(())
}

fn bench_case(name: &str, mut run: impl FnMut() -> Result<(), String>) -> Result<(), String> {
    run()?;
    let mut samples = Vec::with_capacity(BENCH_ITERATIONS);
    for _ in 0..BENCH_ITERATIONS {
        let start = Instant::now();
        run()?;
        samples.push(start.elapsed().as_secs_f64() * 1_000.0);
    }
    samples.sort_by(f64::total_cmp);
    let p50 = samples[samples.len() / 2];
    // nearest-rank：20 个样本的 p95 取第 19 个，而不是直接把最大值当 p95
    let rank = (samples.len() * BENCH_PERCENTILE).div_ceil(100);
    let p95 = samples[rank.saturating_sub(1).min(samples.len() - 1)];
    println!("MEDIA_BENCH {name} p50={p50:.3}ms p95={p95:.3}ms");
    Ok(())
}

fn smoke() -> Result<(), String> {
    // 解码源图与终端编码是图片链路最重的两层，预算漂移会直接反映到常驻内存
    if SOURCE_BYTES + TERMINAL_ENCODE_BYTES as u64 > 96 * 1024 * 1024 {
        return Err("decode and encode budgets must stay under 96 MiB".to_owned());
    }
    if ARTIFACT_ENTRY_BYTES + ARTIFACT_RESOLVED_BYTES != ARTIFACT_BYTES {
        return Err("artifact budgets must add up to the envelope".to_owned());
    }
    if MAX_IMAGE_PIXELS != 4096_u64 * 4096 {
        return Err("decode cap must stay at 4096 squared".to_owned());
    }
    if THUMBNAIL_COLUMNS > PREVIEW_COLUMNS || THUMBNAIL_ROWS > PREVIEW_ROWS {
        return Err("thumbnail must stay smaller than preview".to_owned());
    }
    let artwork = Artwork::Raster(Arc::new(tui_render::ImageSurface {
        width: 4,
        height: 2,
        rgba: vec![0; 4 * 2 * 4],
    }));
    if artwork.byte_len() != 4 * 2 * 4 {
        return Err("raster byte accounting drifted".to_owned());
    }

    let working = picture::decode_working_copy(GRADIENT_PNG)
        .map_err(|error| format!("decode: {}", describe(&error)))?;
    let thumb = picture::thumbnail(
        &working,
        u32::from(THUMBNAIL_COLUMNS),
        u32::from(THUMBNAIL_ROWS) * 2,
    )
    .map_err(|error| format!("thumbnail: {}", describe(&error)))?;
    if thumb.width > u32::from(THUMBNAIL_COLUMNS) || thumb.height > u32::from(THUMBNAIL_ROWS) * 2 {
        return Err("thumbnail exceeded its cell box".to_owned());
    }
    let preview = picture::preview(
        &working,
        u32::from(PREVIEW_COLUMNS),
        u32::from(PREVIEW_ROWS) * 2,
        100,
        0,
        0,
    )
    .map_err(|error| format!("preview: {}", describe(&error)))?;
    if preview.width > u32::from(PREVIEW_COLUMNS) || preview.height > u32::from(PREVIEW_ROWS) * 2 {
        return Err("preview exceeded its cell box".to_owned());
    }

    let mut resolver = ImageResolver::new();
    let check = asset::find("icons", "check")
        .ok_or_else(|| "generated check icon is missing".to_owned())?;
    let ladder_spec = ImageSpec::new(
        ImageSource::Asset {
            asset: check,
            variant: Some("light"),
        },
        (4, 2),
        (10, 20),
    );
    let ladder = resolver
        .resolve(&ladder_spec, None)
        .map_err(|error| format!("asset ladder: {}", describe(&error)))?;
    if ladder.ladder != Some(40)
        || !ladder
            .sixel
            .as_ref()
            .is_some_and(|sixel| sixel.starts_with("\u{1b}P"))
    {
        return Err("built-in asset must reuse a preencoded sixel".to_owned());
    }
    let off_ladder = ImageSpec::new(
        ImageSource::Asset {
            asset: check,
            variant: Some("dark"),
        },
        (3, 15),
        (10, 2),
    );
    let runtime = resolver
        .resolve(&off_ladder, None)
        .map_err(|error| format!("asset runtime: {}", describe(&error)))?;
    if runtime.ladder.is_some() || runtime.sixel.is_some() {
        return Err("off-ladder asset must fall back to runtime rasterization".to_owned());
    }

    let linear = math::linearize(r"\frac{a+b}{c}")
        .map_err(|error| format!("math text: {}", describe(&error)))?;
    if linear != "(a+b)/c" {
        return Err(format!("unexpected math linearization: {linear}"));
    }
    let Artwork::Lines(lines) = math::text::artwork(r"\frac{a+b}{c}", 40)
        .map_err(|error| format!("math artwork: {}", describe(&error)))?
    else {
        return Err("math text must produce lines".to_owned());
    };
    if lines.len() > MATH_TEXT_MAX_LINES {
        return Err("math text exceeded its line budget".to_owned());
    }
    let raster = math::raster::render("x^2+1", 80, 96, MediaTheme::LIGHT)
        .map_err(|error| format!("math raster: {}", describe(&error)))?;
    if raster.width > 80 || raster.height > 96 {
        return Err("math raster exceeded its cell box".to_owned());
    }
    if math::linearize(r"\frac").is_ok() {
        return Err("broken math must fail".to_owned());
    }

    let flowchart = "flowchart LR\n  A[Start] --> B[End]";
    let Artwork::Lines(mermaid_lines) = mermaid::text::artwork(flowchart, 60)
        .map_err(|error| format!("mermaid text: {}", describe(&error)))?
    else {
        return Err("mermaid text must produce lines".to_owned());
    };
    if mermaid_lines.is_empty() {
        return Err("mermaid text produced no rows".to_owned());
    }
    let mermaid_raster = mermaid::raster::render(flowchart, 320, 192, 16, MediaTheme::LIGHT)
        .map_err(|error| format!("mermaid raster: {}", describe(&error)))?;
    if mermaid_raster.width > 320 || mermaid_raster.height > 192 {
        return Err("mermaid raster exceeded its cell box".to_owned());
    }
    if mermaid::text::artwork("not-diagram\n  nonsense", 60).is_ok() {
        return Err("broken mermaid must fail".to_owned());
    }

    println!(
        "MEDIA_SMOKE ok (thumb {}x{}, preview {}x{}, math {} lines, raster {}x{}, mermaid {} lines)",
        thumb.width,
        thumb.height,
        preview.width,
        preview.height,
        lines.len(),
        raster.width,
        raster.height,
        mermaid_lines.len()
    );
    Ok(())
}
