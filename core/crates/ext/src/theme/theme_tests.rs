use super::*;

const MINIMAL: &str = r##"{"schemaVersion":1,"id":"x","name":"Dusk","author":"me",
 "tokens":{"light":{"bg":"#FFFFFF","fg":"#111111"},"dark":{"bg":"#000000","fg":"#EEEEEE"}}}"##;

fn write_pack(root: &Path, id: &str, body: &str) {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MANIFEST_NAME), body).unwrap();
}

fn library() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::new(dir.path().join("themes"));
    (dir, library)
}

fn ids(packs: &[Pack]) -> Vec<&str> {
    packs.iter().map(|pack| pack.id.as_str()).collect()
}

/// The directory name is the address a user activates by, so it is what the
/// reader reports — a manifest claiming someone else's id cannot shadow them.
#[test]
fn the_directory_name_is_the_id() {
    let (_guard, library) = library();
    write_pack(library.root(), "dusk", MINIMAL);

    let pack = library.load("dusk").unwrap();
    assert_eq!(pack.id, "dusk");
    assert_eq!(pack.name, "Dusk");
    assert_eq!(pack.tokens["dark"]["bg"], "#000000");
}

/// A token value is interpolated into a stylesheet by whoever renders it, so
/// anything that is not a plain hex colour is dropped here rather than escaped
/// downstream.
#[test]
fn only_plain_hex_colours_survive() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "sneaky",
        r##"{"schemaVersion":1,"name":"Sneaky","tokens":{
          "light":{"bg":"#FFFFFF","evil":"url(http://x/y.png)","brace":"#fff}body{display:none","expr":"var(--x)"},
          "dark":{"bg":"#000000"}}}"##,
    );

    let pack = library.load("sneaky").unwrap();
    assert_eq!(pack.tokens["light"]["bg"], "#FFFFFF");
    for key in ["evil", "brace", "expr"] {
        assert!(!pack.tokens["light"].contains_key(key), "{key} survived");
    }
}

/// A cosmetic file is not worth guessing at: a pack from a newer schema is
/// skipped, and one bad pack must not hide the ones that are fine.
#[test]
fn an_unreadable_pack_is_skipped_without_hiding_the_rest() {
    let (_guard, library) = library();
    write_pack(library.root(), "good", MINIMAL);
    write_pack(
        library.root(),
        "future",
        r##"{"schemaVersion":99,"name":"Future","tokens":{"light":{"bg":"#fff"},"dark":{"bg":"#000"}}}"##,
    );
    write_pack(library.root(), "broken", "not json");
    write_pack(
        library.root(),
        "empty-dark",
        r##"{"schemaVersion":1,"name":"Half","tokens":{"light":{"bg":"#fff"}}}"##,
    );

    let packs = library.list();
    let listed = ids(&packs);
    assert!(listed.contains(&"good"));
    for id in ["future", "broken", "empty-dark"] {
        assert!(!listed.contains(&id), "{id} was listed");
    }
}

/// With nothing installed the list is the shipped set, not an error and not
/// empty: a fresh install has palettes to choose from.
#[test]
fn nothing_installed_reads_as_the_shipped_set() {
    let (_guard, library) = library();
    let packs = library.list();
    assert!(!packs.is_empty());
    for pack in &packs {
        assert!(pack.id.starts_with("official-"), "{}", pack.id);
        assert!(!pack.removable);
    }
}

#[test]
fn a_path_is_not_an_id() {
    let (_guard, library) = library();
    for id in [
        "../escape",
        "a/b",
        "a\\b",
        "",
        "  ",
        ".",
        "..",
        "dusk.",
        "a\0b",
    ] {
        assert!(
            matches!(library.load(id), Err(Error::BadId)),
            "load({id:?}) was not a bad id"
        );
    }
}

/// The shipped packs are the starting point a fresh install has and the sample
/// an agent copies when it authors one, so they have to decode with the same
/// reader everything else goes through.
#[test]
fn the_shipped_packs_are_readable_and_complete() {
    let (_guard, library) = library();
    let packs = library.list();
    assert!(packs.len() >= 8, "{} packs", packs.len());
    for pack in &packs {
        assert!(!pack.name.is_empty(), "{} has no name", pack.id);
        assert!(!pack.tokens["light"].is_empty(), "{}", pack.id);
        assert!(!pack.tokens["dark"].is_empty(), "{}", pack.id);
        for key in ["bg", "fg"] {
            assert!(pack.tokens["dark"].contains_key(key), "{} {key}", pack.id);
        }
        assert!(pack.warnings.is_empty(), "{}: {:?}", pack.id, pack.warnings);
    }
    assert!(library.load(&packs[0].id).is_ok());
}

/// A user's own copy of a palette is the one they meant, so it shadows the
/// shipped pack of the same id rather than appearing twice.
#[test]
fn an_installed_pack_shadows_the_shipped_one() {
    let (_guard, library) = library();
    let shipped_packs = library.list();
    let id = shipped_packs[0].id.clone();
    write_pack(
        library.root(),
        &id,
        r##"{"schemaVersion":1,"name":"Mine","tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );

    let after = library.list();
    assert_eq!(after.len(), shipped_packs.len());
    let mine = after.iter().find(|pack| pack.id == id).unwrap();
    assert_eq!(mine.name, "Mine");
    assert!(mine.removable);
    assert_eq!(library.load(&id).unwrap().name, "Mine");
}

/// A recipe is the one part of a pack that is not a colour, so what it may say
/// is the schema's enumeration rather than free text.
#[test]
fn only_the_declared_recipe_tiers_are_kept() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "tiered",
        r##"{"schemaVersion":1,"name":"Tiered",
         "recipes":{"density":"compact","corners":"round"},
         "tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );
    write_pack(
        library.root(),
        "invented",
        r##"{"schemaVersion":1,"name":"Invented",
         "recipes":{"density":"sparse","corners":"bevelled"},
         "tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );

    let tiered = library.load("tiered").unwrap();
    let recipes = tiered.recipes.expect("the declared tiers survive");
    assert_eq!(recipes.density, "compact");
    assert_eq!(recipes.corners, "round");

    let invented = library.load("invented").unwrap();
    assert!(invented.recipes.is_none());
    assert_eq!(invented.warnings.len(), 2);
}

/// A pack written before the field existed carries no recipes, and the reader
/// must not invent a tier for it.
#[test]
fn a_pack_without_recipes_keeps_them_absent() {
    let (_guard, library) = library();
    write_pack(library.root(), "plain", MINIMAL);
    assert!(library.load("plain").unwrap().recipes.is_none());
}

#[test]
fn a_dropped_token_is_reported_and_the_good_ones_are_kept() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "partial",
        r##"{"schemaVersion":1,"name":"Partial","tokens":{
          "light":{"bg":"#ffffff","fg":"#000000","radiusSm":"huge","glow":"#ff0000"},
          "dark":{"bg":"#000000","fg":"#ffffff"}}}"##,
    );

    let pack = library.load("partial").unwrap();
    assert_eq!(pack.tokens["light"]["bg"], "#ffffff");
    assert!(!pack.tokens["light"].contains_key("radiusSm"));
    assert_eq!(pack.warnings.len(), 2);
}

/// The status names carry meaning rather than taste, so a pack that tries to
/// recolour them loses those tokens and is told so, next to the decorative
/// ones it set and keeps.
#[test]
fn a_status_name_is_dropped_next_to_kept_decoration() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "mono",
        r##"{"schemaVersion":1,"name":"Mono","tokens":{
          "light":{"bg":"#ffffff","fg":"#000000","link":"#111111","brand":"#222222","halo":"#333333","labelAgent":"#444444","net":"#555555","deleg":"#666666"},
          "dark":{"bg":"#000000","fg":"#ffffff"}}}"##,
    );

    let pack = library.load("mono").unwrap();
    for kept in ["link", "brand", "halo", "labelAgent"] {
        assert!(pack.tokens["light"].contains_key(kept), "{kept} dropped");
    }
    for dropped in ["net", "deleg"] {
        assert!(!pack.tokens["light"].contains_key(dropped));
    }
    assert_eq!(pack.warnings.len(), 2);
}

/// A pack that ships no image still describes how it wants one placed, so a
/// user dropping their own picture in gets that placement rather than a
/// centred default.
#[test]
fn a_background_placement_survives_a_missing_image() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "placed",
        r##"{"schemaVersion":1,"name":"Placed",
          "background":{"image":"background.webp","focusX":0.8,"focusY":0.3,"safeArea":"left","homeOpacity":0.9,"taskOpacity":0.15},
          "tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );

    let pack = library.load("placed").unwrap();
    let background = pack.background.expect("the placement was dropped");
    assert!(!background.image);
    assert_eq!(background.focus_x, 0.8);
    assert_eq!(background.safe_area, "left");
    assert_eq!(background.task_opacity, 0.15);
}

/// Out-of-range numbers are clamped rather than rejected: a pack is cosmetic,
/// and an opacity of 4 should read as opaque, not fail to load.
#[test]
fn background_numbers_are_clamped_and_an_unknown_safe_area_is_dropped() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "wild",
        r##"{"schemaVersion":1,"name":"Wild",
          "background":{"focusX":9,"focusY":-3,"homeOpacity":4,"taskOpacity":-1,"safeArea":"sideways"},
          "tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );

    let background = library.load("wild").unwrap().background.unwrap();
    assert_eq!(background.focus_x, 1.0);
    assert_eq!(background.focus_y, 0.0);
    assert_eq!(background.home_opacity, 1.0);
    assert_eq!(background.task_opacity, 0.0);
    assert!(background.safe_area.is_empty());
}

#[test]
fn a_text_glow_value_is_kept_only_when_the_frontend_can_spell_it() {
    let (_guard, library) = library();
    for (field, want, warnings) in [
        ("", "", 0),
        (r##""textGlow":null"##, "", 0),
        (r##""textGlow":"default""##, "default", 0),
        (r##""textGlow":"none""##, "none", 0),
        (r##""textGlow":"bright""##, "", 1),
        (r##""textGlow":"none; color: red""##, "", 1),
    ] {
        let id = format!("glow-{}", want.len() + warnings);
        let body = format!(
            r##"{{"schemaVersion":1,"name":"Glow","tokens":{{"light":{{"bg":"#FFFFFF"}},"dark":{{"bg":"#000000"}}}},"background":{{{field}}}}}"##
        );
        write_pack(library.root(), &id, &body);
        let pack = library.load(&id).unwrap();
        let background = pack.background.expect("a background was declared");
        assert_eq!(background.text_glow, want, "field {field:?}");
        assert_eq!(pack.warnings.len(), warnings, "field {field:?}");
        if warnings > 0 {
            assert!(pack.warnings[0].contains("textGlow"));
        }
    }
}

#[test]
fn a_background_of_the_wrong_shape_refuses_the_manifest() {
    let (_guard, library) = library();
    for value in ["false", "7", "{}", "[]"] {
        let id = format!("glow-type-{value}");
        write_pack(
            library.root(),
            &id,
            &format!(
                r##"{{"schemaVersion":1,"name":"Glow","tokens":{{"light":{{"bg":"#FFFFFF"}},"dark":{{"bg":"#000000"}}}},"background":{{"textGlow":{value}}}}}"##
            ),
        );
        // No pack of this id ships, so an error is the library read refusing
        // the manifest rather than a fallback to something else.
        assert!(library.load(&id).is_err(), "textGlow {value} was accepted");
        let packs = library.list();
        assert!(!ids(&packs).contains(&id.as_str()));
    }
}

#[test]
fn surface_opacities_are_per_scheme_per_surface_and_clamped() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "surfaces",
        r##"{"schemaVersion":1,"tokens":{"light":{"bg":"#fff"},"dark":{"bg":"#111"}},
          "background":{"surfaceOpacity":{"dark":{"nav":0,"rail":0.45,"chrome":0.8,"side":1,"compose":0.88},"light":{"nav":0.6}}}}"##,
    );
    let background = library.load("surfaces").unwrap().background.unwrap();
    let opacities = background.surface_opacity.expect("both schemes named");
    let dark = opacities.dark.expect("the dark scheme");
    assert_eq!(dark.nav, Some(0.0));
    assert_eq!(dark.rail, Some(0.45));
    assert_eq!(dark.chrome, Some(0.8));
    assert_eq!(dark.side, Some(1.0));
    assert_eq!(dark.compose, Some(0.88));
    assert_eq!(opacities.light.expect("the light scheme").nav, Some(0.6));
}

#[test]
fn an_unknown_surface_or_scheme_is_reported_and_dropped() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "unknown-surface",
        r##"{"schemaVersion":1,"tokens":{"light":{"bg":"#fff"},"dark":{"bg":"#111"}},
          "background":{"surfaceOpacity":{"dark":{"sidebar":0.4,"rail":0.5}}}}"##,
    );
    let pack = library.load("unknown-surface").unwrap();
    let dark = pack
        .background
        .unwrap()
        .surface_opacity
        .unwrap()
        .dark
        .unwrap();
    assert_eq!(dark.rail, Some(0.5));
    assert_eq!(dark.nav, None);
    assert_eq!(
        pack.warnings,
        ["background.surfaceOpacity.dark: \"sidebar\" is not a surface"]
    );

    write_pack(
        library.root(),
        "unknown-scheme",
        r##"{"schemaVersion":1,"tokens":{"light":{"bg":"#fff"},"dark":{"bg":"#111"}},
          "background":{"surfaceOpacity":{"sepia":{"rail":0.4}}}}"##,
    );
    let pack = library.load("unknown-scheme").unwrap();
    assert!(pack.background.unwrap().surface_opacity.is_none());
    assert_eq!(
        pack.warnings,
        ["background.surfaceOpacity: \"sepia\" is not a scheme"]
    );
}

#[test]
fn a_surface_opacity_of_the_wrong_shape_refuses_the_manifest() {
    let (_guard, library) = library();
    for (index, value) in ["0.62", r##"{"dark":{"nav":"0.5"}}"##, r##"{"dark":[]}"##]
        .into_iter()
        .enumerate()
    {
        let id = format!("surface-shape-{index}");
        write_pack(
            library.root(),
            &id,
            &format!(
                r##"{{"schemaVersion":1,"tokens":{{"light":{{"bg":"#fff"}},"dark":{{"bg":"#111"}}}},"background":{{"surfaceOpacity":{value}}}}}"##
            ),
        );
        assert!(
            library.load(&id).is_err(),
            "surfaceOpacity {value} was accepted"
        );
        let packs = library.list();
        assert!(!ids(&packs).contains(&id.as_str()));
    }
}

/// A pack without a sky has no use for its colours, so the layer is absent
/// rather than drawn in a default tone.
#[test]
fn a_sky_is_absent_unless_the_pack_declares_one() {
    let (_guard, library) = library();
    write_pack(library.root(), "plain", MINIMAL);
    assert!(library.load("plain").unwrap().sky.is_none());

    write_pack(
        library.root(),
        "sky",
        r##"{"schemaVersion":1,"tokens":{"light":{"bg":"#fff"},"dark":{"bg":"#111"}},
          "sky":{"ray":"#ffe9b0","cloud":"not a colour","cloudLit":"#ffffff","rayAlpha":0.5,"cloudAlpha":9}}"##,
    );
    let sky = library
        .load("sky")
        .unwrap()
        .sky
        .expect("the sky was dropped");
    assert_eq!(sky.ray, "#ffe9b0");
    assert!(sky.cloud.is_empty());
    assert_eq!(sky.cloud_lit, "#ffffff");
    assert_eq!(sky.ray_alpha, 0.5);
    assert_eq!(sky.cloud_alpha, 1.0);
}

#[test]
fn a_shipped_pack_serves_both_of_its_images() {
    let (_guard, library) = library();
    let background = library
        .asset("official-noir-gold", Kind::Background)
        .unwrap();
    assert!(!background.bytes.is_empty());
    assert_eq!(background.content_type, "image/webp");
    assert!(library.asset("official-noir-gold", Kind::Preview).is_ok());
}

#[test]
fn an_installed_image_shadows_the_shipped_one() {
    let (_guard, library) = library();
    let dir = library.root().join("official-noir-gold");
    std::fs::create_dir_all(&dir).unwrap();
    let mine = b"\x89PNG\r\n\x1a\n mine".to_vec();
    std::fs::write(dir.join("background.png"), &mine).unwrap();

    let asset = library
        .asset("official-noir-gold", Kind::Background)
        .unwrap();
    assert_eq!(asset.bytes, mine);
    assert_eq!(asset.content_type, "image/png");
}

#[test]
fn an_id_that_escapes_the_library_never_becomes_a_filename() {
    let (_guard, library) = library();
    for id in ["..", "../..", "a/b", "a\\b", "", "  "] {
        assert!(
            matches!(library.asset(id, Kind::Background), Err(Error::BadId)),
            "asset({id:?}) resolved"
        );
    }
}

#[test]
fn an_unknown_kind_never_resolves() {
    assert_eq!(Kind::parse("manifest"), None);
    assert_eq!(Kind::parse("../theme.json"), None);
    let (_guard, library) = library();
    assert!(
        library
            .asset("official-noir-gold", Kind::Background)
            .is_ok()
    );
}

/// A pack directory that resolves outside the library is not one this library
/// owns, whatever it is a link to.
#[cfg(unix)]
#[test]
fn a_pack_directory_linked_out_of_the_library_is_not_read() {
    let (guard, library) = library();
    let outside = guard.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join(MANIFEST_NAME), MINIMAL).unwrap();
    std::fs::create_dir_all(library.root()).unwrap();
    std::os::unix::fs::symlink(&outside, library.root().join("linked")).unwrap();

    assert!(matches!(library.load("linked"), Err(Error::NoPack { .. })));
    assert!(!ids(&library.list()).contains(&"linked"));
}

#[test]
fn removal_deletes_one_pack_and_nothing_else() {
    let (_guard, library) = library();
    write_pack(library.root(), "dusk", MINIMAL);
    write_pack(library.root(), "keep", MINIMAL);

    library.remove("dusk").unwrap();
    assert!(!library.root().join("dusk").exists());
    assert!(library.root().join("keep").join(MANIFEST_NAME).exists());
}

#[test]
fn removal_refuses_what_the_library_does_not_hold() {
    let (_guard, library) = library();
    for id in ["never-installed", "plugin:foo:bar"] {
        assert!(
            matches!(library.remove(id), Err(Error::NotInstalled)),
            "remove({id:?})"
        );
    }
    for id in ["", ".", "..", "a/b", "a\\b", "a\0b", "dusk."] {
        assert!(
            matches!(library.remove(id), Err(Error::BadId)),
            "remove({id:?})"
        );
    }
}

#[test]
fn only_library_packs_are_marked_removable() {
    let (_guard, library) = library();
    write_pack(library.root(), "dusk", MINIMAL);
    let packs = library.list();
    let mine = packs
        .iter()
        .filter(|pack| pack.id == "dusk" && pack.removable)
        .count();
    let shipped = packs.iter().filter(|pack| !pack.removable).count();
    assert_eq!(mine, 1);
    assert!(shipped > 0);
}

#[test]
fn a_shipped_pack_is_reported_so_a_removed_copy_leaves_something_to_load() {
    assert!(shipped("official-noir-gold"));
    assert!(!shipped("dusk"));
    assert!(!shipped("../official-noir-gold"));
}

#[test]
fn the_wire_shape_matches_the_window_contract() {
    let (_guard, library) = library();
    write_pack(
        library.root(),
        "wire",
        r##"{"schemaVersion":1,"name":"Wire","author":"me","description":"d",
          "recipes":{"density":"compact"},
          "background":{"focusX":0.25,"textGlow":"none"},
          "tokens":{"light":{"bg":"#FFFFFF"},"dark":{"bg":"#000000"}}}"##,
    );
    let pack = library.load("wire").unwrap();
    let json: serde_json::Value = serde_json::to_value(&pack).unwrap();
    let object = json.as_object().unwrap();
    for key in ["id", "name", "author", "description", "tokens"] {
        assert!(object.contains_key(key), "{key} is missing");
    }
    for key in ["sky", "hasPreview", "removable", "warnings"] {
        assert!(!object.contains_key(key), "{key} must be omitted");
    }
    assert_eq!(json["recipes"]["density"], "compact");
    assert!(json["recipes"].get("corners").is_none());
    assert_eq!(json["background"]["focusX"], 0.25);
    assert_eq!(json["background"]["focusY"], 0.5);
    assert_eq!(json["background"]["image"], false);
    assert_eq!(json["background"]["textGlow"], "none");
    assert!(json["background"].get("safeArea").is_none());
    assert!(json["background"].get("surfaceOpacity").is_none());
    assert_eq!(json["tokens"]["light"]["bg"], "#FFFFFF");
}
