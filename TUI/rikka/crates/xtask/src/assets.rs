//! 内置图片资产生成：`assets/assets.toml` → 尺寸档 RGBA → Sixel 预编码 → Rust 清单
//!
//! 配方只有 ladder 与 tiers 两种，组名只是数据；产物提交仓库，日常构建不跑
//! resvg/icy_sixel。图标或头像改动后重跑 `cargo run -p xtask -- assets`

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};
use serde::Deserialize;

const MANIFEST: &str = "assets/assets.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    output: Output,
    groups: BTreeMap<String, Group>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    rust: PathBuf,
    data: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    path: PathBuf,
    recipe: Recipe,
    #[serde(default)]
    sizes: Vec<u32>,
    #[serde(default)]
    cell_widths: Vec<u32>,
    columns: Option<u32>,
    rows: Option<u32>,
    cell_aspect: Option<[u32; 2]>,
    #[serde(default)]
    embed_svg: bool,
    #[serde(default)]
    variants: BTreeMap<String, String>,
    sixel: Sixel,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Recipe {
    Ladder,
    Tiers,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Sixel {
    colors: u16,
    diffusion: f32,
}

struct Plan {
    rust_output: PathBuf,
    rust_dir: PathBuf,
    data_dir: PathBuf,
    groups: Vec<GroupPlan>,
}

struct GroupPlan {
    name: String,
    recipe: Recipe,
    sizes: Vec<u32>,
    cell_widths: Vec<u32>,
    columns: u32,
    rows: u32,
    cell_aspect: (u32, u32),
    embed_svg: bool,
    variants: Vec<(String, [u8; 3])>,
    sixel: Sixel,
    sources: Vec<Source>,
}

struct Source {
    id: String,
    token: String,
    path: PathBuf,
    format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Svg,
    Raster,
}

struct SourceConst {
    name: String,
    include: String,
}

struct Record {
    group: String,
    id: String,
    variant: Option<String>,
    size: u32,
    width: u32,
    height: u32,
    file: String,
    sixel: String,
    source: Option<String>,
}

struct Rendered {
    records: Vec<Record>,
    files: Vec<(String, Vec<u8>)>,
    encoded_bytes: usize,
}

struct Outputs {
    manifest: String,
    files: Vec<(String, Vec<u8>)>,
    records: usize,
    encoded_bytes: usize,
}

struct RecordInput<'a> {
    group: &'a GroupPlan,
    source: &'a Source,
    variant: Option<&'a (String, [u8; 3])>,
    size: u32,
    raster: &'a Raster,
    source_static: Option<&'a str>,
}

#[derive(Debug)]
struct Raster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

enum Decoded {
    Svg(String),
    Raster(image::RgbaImage),
}

pub(crate) fn generate(root: &Path) -> Result<(), Vec<String>> {
    let plan = load_plan(root)?;
    let outputs = render_outputs(&plan).map_err(|error| vec![error])?;
    write_outputs(&plan, &outputs).map_err(|error| vec![error])
}

/// 按清单在内存中重算产物，与磁盘逐字节比较；不写盘
pub(crate) fn check(root: &Path) -> Result<(), Vec<String>> {
    let plan = load_plan(root)?;
    let outputs = render_outputs(&plan).map_err(|error| vec![error])?;
    check_outputs(&plan, &outputs)
}

fn load_plan(root: &Path) -> Result<Plan, Vec<String>> {
    let manifest_path = root.join(MANIFEST);
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| vec![format!("cannot read {}: {error}", manifest_path.display())])?;
    let manifest: Manifest = toml_edit::de::from_str(&text)
        .map_err(|error| vec![format!("{}: {error}", manifest_path.display())])?;
    build_plan(root, manifest)
}

fn build_plan(root: &Path, manifest: Manifest) -> Result<Plan, Vec<String>> {
    let Manifest {
        output,
        groups: specs,
    } = manifest;
    let mut errors = Vec::new();

    let rust_output = root.join(&output.rust);
    let data_dir = root.join(&output.data);
    if !relative_path_ok(&output.rust) || !output.rust.starts_with("crates") {
        errors.push("output.rust must be a relative path under crates/".to_owned());
    }
    if output
        .rust
        .extension()
        .is_none_or(|extension| extension != "rs")
    {
        errors.push("output.rust must end with .rs".to_owned());
    }
    if !relative_path_ok(&output.data) || !output.data.starts_with("assets") {
        errors.push("output.data must be a relative path under assets/".to_owned());
    }

    let assets_dir = root.join("assets");
    let mut groups = Vec::new();
    let mut seen_dirs: Vec<(String, PathBuf)> = Vec::new();
    for (name, spec) in specs {
        if !relative_path_ok(&spec.path) {
            errors.push(format!(
                "group `{name}` path must be relative and contain no `..`"
            ));
            continue;
        }
        errors.extend(validate_group(&name, &spec));

        let dir = assets_dir.join(&spec.path);
        if !dir.is_dir() {
            errors.push(format!(
                "group `{name}` path is not a directory: {}",
                dir.display()
            ));
            continue;
        }
        let canonical = match fs::canonicalize(&dir) {
            Ok(path) => path,
            Err(error) => {
                errors.push(format!("cannot resolve group `{name}`: {error}"));
                continue;
            }
        };
        for (other, other_dir) in &seen_dirs {
            if overlap(&canonical, other_dir) {
                errors.push(format!(
                    "group `{name}` overlaps group `{other}`: {}",
                    canonical.display()
                ));
            }
        }
        seen_dirs.push((name.clone(), canonical));

        let sources = match collect_sources(&dir) {
            Ok(sources) if sources.is_empty() => {
                errors.push(format!(
                    "group `{name}` has no images under {}",
                    dir.display()
                ));
                continue;
            }
            Ok(sources) => sources,
            Err(error) => {
                errors.push(format!("group `{name}`: {error}"));
                continue;
            }
        };
        if spec.recipe == Recipe::Tiers && sources.iter().any(|source| source.format == Format::Svg)
        {
            errors.push(format!(
                "group `{name}` uses tiers and cannot take SVG sources"
            ));
        }
        let variants = spec
            .variants
            .iter()
            .map(|(variant, color)| (variant.clone(), parse_color(color).unwrap_or([0, 0, 0])))
            .collect();
        groups.push(GroupPlan {
            name,
            recipe: spec.recipe,
            sizes: spec.sizes,
            cell_widths: spec.cell_widths,
            columns: spec.columns.unwrap_or(0),
            rows: spec.rows.unwrap_or(0),
            cell_aspect: spec
                .cell_aspect
                .map_or((1, 2), |aspect| (aspect[0], aspect[1])),
            embed_svg: spec.embed_svg,
            variants,
            sixel: spec.sixel,
            sources,
        });
    }

    if errors.is_empty() {
        let rust_dir = rust_output
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Ok(Plan {
            rust_output,
            rust_dir,
            data_dir,
            groups,
        })
    } else {
        Err(errors)
    }
}

fn validate_group(name: &str, spec: &Group) -> Vec<String> {
    let mut errors = Vec::new();
    if !valid_name(name) {
        errors.push(format!(
            "group name `{name}` must use ASCII letters, digits, `-` or `_`"
        ));
    }
    match spec.recipe {
        Recipe::Ladder => {
            if spec.sizes.is_empty() {
                errors.push(format!("group `{name}` needs at least one ladder size"));
            } else if !increasing(&spec.sizes) {
                errors.push(format!(
                    "group `{name}` sizes must be positive and increasing"
                ));
            }
            if !spec.cell_widths.is_empty() {
                errors.push(format!(
                    "group `{name}` is ladder and cannot declare cell_widths"
                ));
            }
            if spec.columns.is_some() || spec.rows.is_some() || spec.cell_aspect.is_some() {
                errors.push(format!(
                    "group `{name}` is ladder and cannot declare cell box fields"
                ));
            }
        }
        Recipe::Tiers => {
            if !spec.sizes.is_empty() {
                errors.push(format!("group `{name}` is tiers and cannot declare sizes"));
            }
            if spec.cell_widths.is_empty() {
                errors.push(format!("group `{name}` needs at least one cell width"));
            } else if !increasing(&spec.cell_widths) {
                errors.push(format!(
                    "group `{name}` cell widths must be positive and increasing"
                ));
            }
            if spec
                .columns
                .is_none_or(|value| !(1..=u32::from(u16::MAX)).contains(&value))
            {
                errors.push(format!(
                    "group `{name}` columns must be within 1..={}",
                    u16::MAX
                ));
            }
            if spec
                .rows
                .is_none_or(|value| !(1..=u32::from(u16::MAX)).contains(&value))
            {
                errors.push(format!(
                    "group `{name}` rows must be within 1..={}",
                    u16::MAX
                ));
            }
            if spec
                .cell_aspect
                .is_none_or(|aspect| aspect[0] == 0 || aspect[1] == 0)
            {
                errors.push(format!(
                    "group `{name}` needs a positive two-element cell_aspect"
                ));
            }
            if spec.embed_svg {
                errors.push(format!(
                    "group `{name}` is tiers and cannot embed SVG sources"
                ));
            }
            if !spec.variants.is_empty() {
                errors.push(format!(
                    "group `{name}` is tiers and cannot declare variants"
                ));
            }
        }
    }
    if !(2..=256).contains(&spec.sixel.colors) {
        errors.push(format!(
            "group `{name}` sixel colors must be within 2..=256"
        ));
    }
    if !spec.sixel.diffusion.is_finite() || !(0.0..=1.0).contains(&spec.sixel.diffusion) {
        errors.push(format!(
            "group `{name}` sixel diffusion must be within 0.0..=1.0"
        ));
    }
    for (variant, color) in &spec.variants {
        if !valid_name(variant) {
            errors.push(format!(
                "group `{name}` variant `{variant}` must use ASCII letters, digits, `-` or `_`"
            ));
        }
        if parse_color(color).is_none() {
            errors.push(format!(
                "group `{name}` variant `{variant}` color must be #rrggbb"
            ));
        }
    }
    errors
}

fn collect_sources(dir: &Path) -> Result<Vec<Source>, String> {
    let mut sources = Vec::new();
    walk_sources(dir, dir, &mut sources)?;
    sources.sort_by(|left, right| left.id.cmp(&right.id));
    let mut ids = BTreeSet::new();
    for source in &sources {
        if !ids.insert(source.id.clone()) {
            return Err(format!("duplicate image id `{}`", source.id));
        }
    }
    Ok(sources)
}

fn walk_sources(root: &Path, dir: &Path, sources: &mut Vec<Source>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("cannot stat {}: {error}", entry.path().display()))?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            walk_sources(root, &path, sources)?;
            continue;
        }
        let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
            continue;
        };
        let format = match extension.to_ascii_lowercase().as_str() {
            "svg" => Format::Svg,
            "png" | "jpg" | "jpeg" | "webp" | "gif" => Format::Raster,
            _ => continue,
        };
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("{} is outside {}", path.display(), root.display()))?;
        let id = relative
            .with_extension("")
            .components()
            .filter_map(|component| match component {
                Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        if id.is_empty() {
            continue;
        }
        sources.push(Source {
            token: sanitize(&id),
            id,
            path,
            format,
        });
    }
    Ok(())
}

fn render_outputs(plan: &Plan) -> Result<Outputs, String> {
    let constants = source_constants(plan)?;
    let rendered = render_all(plan, &constants)?;
    let manifest = render_manifest(plan, &rendered.records, &constants, rendered.encoded_bytes);
    Ok(Outputs {
        manifest,
        files: rendered.files,
        records: rendered.records.len(),
        encoded_bytes: rendered.encoded_bytes,
    })
}

fn write_outputs(plan: &Plan, outputs: &Outputs) -> Result<(), String> {
    fs::create_dir_all(&plan.data_dir)
        .map_err(|error| format!("cannot create {}: {error}", plan.data_dir.display()))?;
    for entry in fs::read_dir(&plan.data_dir)
        .map_err(|error| format!("cannot read {}: {error}", plan.data_dir.display()))?
    {
        let entry =
            entry.map_err(|error| format!("cannot read {}: {error}", plan.data_dir.display()))?;
        if entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "rgba")
        {
            fs::remove_file(entry.path())
                .map_err(|error| format!("cannot remove {}: {error}", entry.path().display()))?;
        }
    }
    for (file, bytes) in &outputs.files {
        let path = plan.data_dir.join(file);
        fs::write(&path, bytes)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    if let Some(parent) = plan.rust_output.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::write(&plan.rust_output, &outputs.manifest)
        .map_err(|error| format!("cannot write {}: {error}", plan.rust_output.display()))?;
    println!(
        "generated {} assets in {} groups ({} encoded bytes) -> {}",
        outputs.records,
        plan.groups.len(),
        outputs.encoded_bytes,
        plan.rust_output.display()
    );
    Ok(())
}

fn check_outputs(plan: &Plan, outputs: &Outputs) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    match fs::read(&plan.rust_output) {
        Ok(actual) if actual == outputs.manifest.as_bytes() => {}
        Ok(_) => errors.push(format!(
            "{} is stale; run `cargo run -p xtask -- assets`",
            plan.rust_output.display()
        )),
        Err(error) => errors.push(format!(
            "cannot read {}: {error}",
            plan.rust_output.display()
        )),
    }

    let expected: BTreeSet<&str> = outputs
        .files
        .iter()
        .map(|(file, _)| file.as_str())
        .collect();
    for (file, bytes) in &outputs.files {
        let path = plan.data_dir.join(file);
        match fs::read(&path) {
            Ok(actual) if actual == *bytes => {}
            Ok(_) => errors.push(format!(
                "{} is stale; run `cargo run -p xtask -- assets`",
                path.display()
            )),
            Err(error) => errors.push(format!("cannot read {}: {error}", path.display())),
        }
    }
    match fs::read_dir(&plan.data_dir).and_then(|entries| entries.collect::<Result<Vec<_>, _>>()) {
        Ok(entries) => {
            for entry in entries {
                let path = entry.path();
                if !path
                    .extension()
                    .is_some_and(|extension| extension == "rgba")
                {
                    continue;
                }
                let name = entry.file_name();
                if !expected.contains(name.to_string_lossy().as_ref()) {
                    errors.push(format!(
                        "{} is extra; remove it or run `cargo run -p xtask -- assets`",
                        path.display()
                    ));
                }
            }
        }
        Err(error) => errors.push(format!("cannot read {}: {error}", plan.data_dir.display())),
    }

    if errors.is_empty() {
        println!(
            "assets check ok ({} assets, {} files)",
            outputs.records,
            outputs.files.len()
        );
        Ok(())
    } else {
        Err(errors)
    }
}

fn source_constants(plan: &Plan) -> Result<BTreeMap<(String, String), SourceConst>, String> {
    let mut constants = BTreeMap::new();
    let mut names = BTreeSet::new();
    for group in &plan.groups {
        for source in &group.sources {
            if !group.embed_svg || source.format != Format::Svg {
                continue;
            }
            let name = format!(
                "SOURCE_{}_{}",
                sanitize(&group.name).to_ascii_uppercase(),
                sanitize(&source.id).to_ascii_uppercase()
            );
            if !names.insert(name.clone()) {
                return Err(format!("duplicate source constant `{name}`"));
            }
            constants.insert(
                (group.name.clone(), source.id.clone()),
                SourceConst {
                    name,
                    include: relative_path(&plan.rust_dir, &source.path),
                },
            );
        }
    }
    Ok(constants)
}

fn render_all(
    plan: &Plan,
    constants: &BTreeMap<(String, String), SourceConst>,
) -> Result<Rendered, String> {
    let mut records = Vec::new();
    let mut files = Vec::new();
    let mut encoded_bytes = 0;
    let mut used_files = BTreeSet::new();
    for group in &plan.groups {
        let variants: Vec<Option<(String, [u8; 3])>> = if group.variants.is_empty() {
            vec![None]
        } else {
            group
                .variants
                .iter()
                .map(|(name, color)| Some((name.clone(), *color)))
                .collect()
        };
        for source in &group.sources {
            let decoded = decode(source)?;
            let source_static = constants
                .get(&(group.name.clone(), source.id.clone()))
                .map(|constant| constant.name.as_str());
            match group.recipe {
                Recipe::Ladder => {
                    for size in &group.sizes {
                        let raster = render_ladder(&decoded, *size)
                            .map_err(|error| format!("{}/{}: {error}", group.name, source.id))?;
                        for variant in &variants {
                            let input = RecordInput {
                                group,
                                source,
                                variant: variant.as_ref(),
                                size: *size,
                                raster: &raster,
                                source_static,
                            };
                            let (record, file) = emit_record(input, &mut used_files)?;
                            encoded_bytes += record.sixel.len();
                            records.push(record);
                            files.push(file);
                        }
                    }
                }
                Recipe::Tiers => {
                    for cell_width in &group.cell_widths {
                        let box_w = group
                            .columns
                            .checked_mul(*cell_width)
                            .ok_or_else(|| format!("group `{}` cell box overflows", group.name))?;
                        let box_h = tier_height(group, *cell_width)?;
                        let raster = render_tiers(&decoded, box_w, box_h)
                            .map_err(|error| format!("{}/{}: {error}", group.name, source.id))?;
                        let input = RecordInput {
                            group,
                            source,
                            variant: None,
                            size: *cell_width,
                            raster: &raster,
                            source_static: None,
                        };
                        let (record, file) = emit_record(input, &mut used_files)?;
                        encoded_bytes += record.sixel.len();
                        records.push(record);
                        files.push(file);
                    }
                }
            }
        }
    }
    Ok(Rendered {
        records,
        files,
        encoded_bytes,
    })
}

fn emit_record(
    input: RecordInput<'_>,
    used_files: &mut BTreeSet<String>,
) -> Result<(Record, (String, Vec<u8>)), String> {
    let variant_token = input.variant.map_or("default", |(name, _)| name.as_str());
    let file = format!(
        "{}__{}.{}.{}.rgba",
        input.group.name, input.source.token, variant_token, input.size
    );
    if !used_files.insert(file.clone()) {
        return Err(format!("generated file name collision: {file}"));
    }
    let mut rgba = input.raster.rgba.clone();
    if let Some((_, color)) = input.variant {
        tint_rgba(&mut rgba, *color);
    }
    let raster = Raster {
        width: input.raster.width,
        height: input.raster.height,
        rgba,
    };
    let sixel = encode_sixel(&raster, &input.group.sixel)?;
    let record = Record {
        group: input.group.name.clone(),
        id: input.source.id.clone(),
        variant: input.variant.map(|(name, _)| name.clone()),
        size: input.size,
        width: raster.width,
        height: raster.height,
        file: file.clone(),
        sixel,
        source: input.source_static.map(str::to_owned),
    };
    Ok((record, (file, raster.rgba)))
}

fn tier_height(group: &GroupPlan, cell_width: u32) -> Result<u32, String> {
    let numerator = u64::from(group.rows)
        .saturating_mul(u64::from(cell_width))
        .saturating_mul(u64::from(group.cell_aspect.1));
    let height = numerator / u64::from(group.cell_aspect.0);
    u32::try_from(height.max(1)).map_err(|_| format!("group `{}` cell box is too tall", group.name))
}

fn decode(source: &Source) -> Result<Decoded, String> {
    match source.format {
        Format::Svg => fs::read_to_string(&source.path)
            .map(Decoded::Svg)
            .map_err(|error| format!("cannot read {}: {error}", source.path.display())),
        Format::Raster => image::open(&source.path)
            .map(|image| Decoded::Raster(image.to_rgba8()))
            .map_err(|error| format!("cannot decode {}: {error}", source.path.display())),
    }
}

fn render_ladder(decoded: &Decoded, edge: u32) -> Result<Raster, String> {
    match decoded {
        Decoded::Svg(svg) => rasterize_svg(svg, edge),
        Decoded::Raster(image) => resize_edge(image, edge),
    }
}

fn render_tiers(decoded: &Decoded, box_w: u32, box_h: u32) -> Result<Raster, String> {
    match decoded {
        Decoded::Raster(image) => fit_into(image, box_w, box_h),
        Decoded::Svg(_) => Err("tiers cannot rasterize SVG sources".to_owned()),
    }
}

fn resize_edge(image: &image::RgbaImage, edge: u32) -> Result<Raster, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("image is empty".to_owned());
    }
    let scale = f64::from(edge) / f64::from(width.max(height));
    let target_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let target_h = (f64::from(height) * scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(
        image,
        target_w,
        target_h,
        image::imageops::FilterType::Lanczos3,
    );
    Ok(Raster {
        width: target_w,
        height: target_h,
        rgba: resized.into_raw(),
    })
}

fn fit_into(image: &image::RgbaImage, box_w: u32, box_h: u32) -> Result<Raster, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("image is empty".to_owned());
    }
    let scale = (f64::from(box_w) / f64::from(width)).min(f64::from(box_h) / f64::from(height));
    let target_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let target_h = (f64::from(height) * scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(
        image,
        target_w,
        target_h,
        image::imageops::FilterType::Lanczos3,
    );
    Ok(Raster {
        width: target_w,
        height: target_h,
        rgba: resized.into_raw(),
    })
}

fn encode_sixel(raster: &Raster, sixel: &Sixel) -> Result<String, String> {
    icy_sixel::sixel_encode(
        &raster.rgba,
        raster.width as usize,
        raster.height as usize,
        &icy_sixel::EncodeOptions {
            max_colors: sixel.colors,
            diffusion: sixel.diffusion,
            quantize_method: icy_sixel::QuantizeMethod::Wu,
        },
    )
    .map_err(|error| format!("sixel: {error}"))
}

fn render_manifest(
    plan: &Plan,
    records: &[Record],
    constants: &BTreeMap<(String, String), SourceConst>,
    encoded_bytes: usize,
) -> String {
    let mut out = String::from(
        "// @generated by `cargo run -p xtask -- assets` from assets/assets.toml; do not edit.\n\
         \n\
         use super::{AssetGroup, AssetRecipe, AssetRecord, AssetVariantDef};\n\n",
    );
    for constant in constants.values() {
        let _ = writeln!(
            out,
            "#[rustfmt::skip]\nstatic {}: &[u8] = include_bytes!({});",
            constant.name,
            rust_literal(&constant.include)
        );
    }
    out.push_str("\n#[rustfmt::skip]\npub(crate) static GROUPS: &[AssetGroup] = &[\n");
    for group in &plan.groups {
        let variants = if group.variants.is_empty() {
            "&[]".to_owned()
        } else {
            let values = group
                .variants
                .iter()
                .map(|(name, color)| {
                    format!(
                        "AssetVariantDef {{ name: {}, color: [{}, {}, {}] }}",
                        rust_literal(name),
                        color[0],
                        color[1],
                        color[2]
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("&[{values}]")
        };
        let sizes = format!(
            "&[{}]",
            group
                .sizes
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let columns = if group.recipe == Recipe::Tiers {
            format!("Some({})", group.columns)
        } else {
            "None".to_owned()
        };
        let rows = if group.recipe == Recipe::Tiers {
            format!("Some({})", group.rows)
        } else {
            "None".to_owned()
        };
        let _ = writeln!(
            out,
            "    AssetGroup {{ name: {}, recipe: AssetRecipe::{}, variants: {}, sizes: {}, columns: {}, rows: {} }},",
            rust_literal(&group.name),
            match group.recipe {
                Recipe::Ladder => "Ladder",
                Recipe::Tiers => "Tiers",
            },
            variants,
            sizes,
            columns,
            rows
        );
    }
    out.push_str("];\n\n#[rustfmt::skip]\npub(crate) static ASSETS: &[AssetRecord] = &[\n");
    for record in records {
        let variant = record.variant.as_ref().map_or_else(
            || "None".to_owned(),
            |value| format!("Some({})", rust_literal(value)),
        );
        let source = record
            .source
            .as_ref()
            .map_or_else(|| "None".to_owned(), |value| format!("Some({value})"));
        let include = relative_path(&plan.rust_dir, &plan.data_dir.join(&record.file));
        let _ = writeln!(
            out,
            "    AssetRecord {{ group: {}, id: {}, variant: {}, size: {}, width: {}, height: {}, rgba: include_bytes!({}), sixel: {}, source: {} }},",
            rust_literal(&record.group),
            rust_literal(&record.id),
            variant,
            record.size,
            record.width,
            record.height,
            rust_literal(&include),
            rust_literal(&record.sixel),
            source
        );
    }
    out.push_str("];\n\n/// 全部记录的 Sixel 总字节\npub(crate) const ENCODED_BYTES: usize = ");
    let _ = writeln!(out, "{encoded_bytes};");
    out
}

fn rasterize_svg(svg: &str, edge: u32) -> Result<Raster, String> {
    let tree = Tree::from_str(svg, &Options::default())
        .map_err(|error| format!("invalid SVG: {error}"))?;
    let size = tree.size();
    let (width, height) = (size.width(), size.height());
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("SVG has an invalid size".to_owned());
    }
    let scale = f64::from(edge.max(1)) / f64::from(width.max(height));
    let output_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let output_h = (f64::from(height) * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(output_w, output_h)
        .ok_or_else(|| format!("cannot allocate {output_w}x{output_h} canvas"))?;
    resvg::render(
        &tree,
        Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.take();
    demultiply_alpha(&mut rgba);
    Ok(Raster {
        width: output_w,
        height: output_h,
        rgba,
    })
}

fn demultiply_alpha(rgba: &mut [u8]) {
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else if alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha) as u8;
            }
        }
    }
}

fn tint_rgba(rgba: &mut [u8], color: [u8; 3]) {
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        if pixel[3] != 0 {
            pixel[..3].copy_from_slice(&color);
        }
    }
}

fn relative_path(from_dir: &Path, target: &Path) -> String {
    let from: Vec<Component<'_>> = from_dir.components().collect();
    let to: Vec<Component<'_>> = target.components().collect();
    let mut common = 0;
    while common < from.len() && common < to.len() && from[common] == to[common] {
        common += 1;
    }
    let mut parts = Vec::new();
    for _ in common..from.len() {
        parts.push("..".to_owned());
    }
    for component in &to[common..] {
        parts.push(component.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("/")
}

fn relative_path_ok(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|value| value.is_ascii_alphanumeric() || matches!(value, '-' | '_'))
}

fn increasing(values: &[u32]) -> bool {
    values.first().is_some_and(|value| *value > 0)
        && values.windows(2).all(|pair| pair[0] < pair[1])
}

fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    Some([
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ])
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn rust_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(8));
    out.push('"');
    for character in text.chars() {
        match character {
            '\x1b' => out.push_str("\\u{1b}"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            character if character.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(character));
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_strictly() {
        assert_eq!(parse_color("#2b2b2b"), Some([0x2b, 0x2b, 0x2b]));
        assert_eq!(parse_color("2b2b2b"), None);
        assert_eq!(parse_color("#2b2b"), None);
        assert_eq!(parse_color("#gg0000"), None);
    }

    #[test]
    fn include_paths_walk_up_to_the_target() {
        let from = Path::new("/repo/crates/media/src/asset");
        let target = Path::new("/repo/assets/generated/icons__check.light.16.rgba");
        assert_eq!(
            relative_path(from, target),
            "../../../../assets/generated/icons__check.light.16.rgba"
        );
    }

    #[test]
    fn sizes_must_start_positive_and_strictly_increase() {
        assert!(increasing(&[16, 24, 32]));
        assert!(!increasing(&[16, 16, 32]));
        assert!(!increasing(&[0, 16]));
        assert!(!increasing(&[]));
    }

    #[test]
    fn sanitize_makes_file_tokens() {
        assert_eq!(sanitize("chevron-right"), "chevron_right");
        assert_eq!(sanitize("nav/back"), "nav_back");
    }

    #[test]
    fn sources_scan_recursively_and_keep_relative_ids() {
        let temp = tempfile::tempdir().unwrap();
        let icons = temp.path().join("icons");
        std::fs::create_dir_all(icons.join("nav")).unwrap();
        std::fs::write(icons.join("check.svg"), b"<svg/>").unwrap();
        std::fs::write(icons.join("nav").join("back.png"), b"png").unwrap();
        std::fs::write(icons.join("notes.txt"), b"ignored").unwrap();

        let sources = collect_sources(&icons).unwrap();
        assert_eq!(
            sources
                .iter()
                .map(|source| (source.id.as_str(), source.token.as_str()))
                .collect::<Vec<_>>(),
            vec![("check", "check"), ("nav/back", "nav_back")]
        );
    }

    #[test]
    fn manifest_rejects_unknown_keys() {
        let text = r#"
[output]
rust = "crates/media/src/asset/generated.rs"
data = "assets/generated"

[groups.icons]
path = "icons"
recipe = "ladder"
sizes = [16]
sixel = { colors = 16, diffusion = 0.0 }
typo = true
"#;
        assert!(toml_edit::de::from_str::<Manifest>(text).is_err());
    }

    fn tier_fixture() -> tempfile::TempDir {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let source = workspace.join("assets/portraits/rikka.png");
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("assets/portraits")).unwrap();
        std::fs::copy(&source, root.join("assets/portraits/a.png")).unwrap();
        std::fs::copy(&source, root.join("assets/portraits/b.png")).unwrap();
        std::fs::write(
            root.join("assets/assets.toml"),
            r#"
[output]
rust = "crates/media/src/asset/generated.rs"
data = "assets/generated"

[groups.portraits]
path = "portraits"
recipe = "tiers"
cell_widths = [8]
columns = 24
rows = 11
cell_aspect = [1, 2]

[groups.portraits.sixel]
colors = 64
diffusion = 0.6
"#,
        )
        .unwrap();
        temp
    }

    #[test]
    fn generation_writes_one_tier_set_per_source_id() {
        let temp = tier_fixture();
        let root = temp.path();
        generate(root).unwrap();
        let manifest =
            std::fs::read_to_string(root.join("crates/media/src/asset/generated.rs")).unwrap();
        assert!(manifest.contains("id: \"a\""));
        assert!(manifest.contains("id: \"b\""));
        assert!(
            root.join("assets/generated/portraits__a.default.8.rgba")
                .is_file()
        );
        assert!(
            root.join("assets/generated/portraits__b.default.8.rgba")
                .is_file()
        );
    }

    #[test]
    fn check_reports_stale_and_extra_files_without_writing() {
        let temp = tier_fixture();
        let root = temp.path();
        generate(root).unwrap();
        check(root).unwrap();

        let data = root.join("assets/generated/portraits__a.default.8.rgba");
        std::fs::write(&data, b"stale").unwrap();
        let errors = check(root).unwrap_err();
        assert!(
            errors.iter().any(|error| error.contains("stale")),
            "{errors:?}"
        );
        assert_eq!(
            std::fs::read(&data).unwrap(),
            b"stale",
            "check must not write"
        );

        generate(root).unwrap();
        std::fs::write(root.join("assets/generated/extra.rgba"), b"extra").unwrap();
        let errors = check(root).unwrap_err();
        assert!(
            errors.iter().any(|error| error.contains("extra")),
            "{errors:?}"
        );
    }
}
