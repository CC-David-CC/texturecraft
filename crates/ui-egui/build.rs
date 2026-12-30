//! Embeds the translation catalogs and the optional craft-fonts faces (storytold/craft-fonts) when
//! `CRAFT_FONTS_DIR` points at a checkout: the interface faces its manifest marks (role `ui`) through
//! `craft-fonts-build`, cut to the characters the catalogs use, as WordCraft does, and Inter for the interface from the
//! checkout's Latin manifest, without its Private Use Area ([`without_private_use`]). Without a checkout the
//! tables are empty and the UI uses egui's and the system's fonts.

use craft_fonts_build::{Embed, parse_manifest};
use craft_i18n_build::Catalogs;
use skera::{Plan, SubsetFlags, subset_font};
use skrifa::raw::collections::IntSet;
use skrifa::raw::types::NameId;
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The checkout's Latin catalog, newer than the core one: a checkout without it keeps the default interface font.
const LATIN_MANIFEST: &str = "fonts/latin-manifest.txt";

/// The interface faces: (style in the manifest, name in the app's font stack).
const INTER: [(&str, &str); 2] = [("Regular", "inter"), ("SemiBold", "inter-semibold")];

fn main() {
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_DIR");
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_REQUIRED");
    let locales = match Catalogs::new("texturecraft").write("craft_i18n.rs") {
        Ok(locales) => locales,
        Err(e) => {
            println!("cargo::error=translation catalogs: {e}");
            Vec::new()
        }
    };
    let catalogs: Vec<PathBuf> = locales.iter().flat_map(|locale| locale.files().map(Path::to_path_buf)).collect();
    if let Err(e) = Embed::new().subset_to(catalogs).write("craft_fonts.rs") {
        println!("cargo::error=craft-fonts: {e}");
    }

    let mut src = String::from("/// The app's Latin faces by name in the font stack.\npub static APP_FACES: &[(&str, &[u8])] = &[\n");
    if let Some(dir) = std::env::var_os("CRAFT_FONTS_DIR").filter(|d| !d.is_empty()).map(PathBuf::from) {
        match inter(&dir) {
            Ok(entries) => src.push_str(&entries),
            Err(e) if std::env::var("CRAFT_FONTS_REQUIRED").is_ok_and(|v| v == "1") => {
                println!("cargo::error=CRAFT_FONTS_DIR={}: {e}", dir.display());
            }
            Err(e) => println!("cargo::warning=building without craft-fonts: CRAFT_FONTS_DIR={}: {e}", dir.display()),
        }
    }
    src.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("app_fonts.rs");
    if let Err(e) = std::fs::write(&out, src) {
        println!("cargo::error=writing {}: {e}", out.display());
    }
}

/// One `(name, include_bytes!(..))` initialiser per Inter face of the checkout's Latin manifest, each cut without
/// its Private Use Area into `OUT_DIR`. Empty when the checkout has no Latin manifest.
fn inter(dir: &Path) -> Result<String, String> {
    let manifest = dir.join(LATIN_MANIFEST);
    println!("cargo::rerun-if-changed={}", manifest.display());
    if !manifest.exists() {
        return Ok(String::new());
    }

    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let entries = parse_manifest(&text).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let mut out = String::new();
    for (style, name) in INTER {
        let entry = entries.iter().find(|e| e.family == "Inter" && e.style == style).ok_or_else(|| format!("no Inter {style} in {LATIN_MANIFEST}"))?;
        let path = dir.join(&entry.file).canonicalize().map_err(|e| format!("{}: {e}", entry.file))?;
        println!("cargo::rerun-if-changed={}", path.display());
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", entry.file))?;
        let cut = without_private_use(&bytes).map_err(|e| format!("{}: {e}", entry.file))?;
        let cut_path = out_dir.join(format!("craft-font-{name}.ttf"));
        std::fs::write(&cut_path, cut).map_err(|e| format!("{}: {e}", cut_path.display()))?;
        let _ = writeln!(out, "    ({name:?}, include_bytes!({:?})),", cut_path.display().to_string());
    }
    Ok(out)
}

/// `font` without the characters of the Private Use Area (U+E000–U+F8FF): the icon font (Phosphor)
/// draws there, and Inter, ahead of it in the fallback list, has alternates of its own there that
/// would show instead of the icons. Everything else (layout features, hinting) is kept, as
/// craft-libs' `craft-fonts-build` subsets.
fn without_private_use(font: &[u8]) -> Result<Vec<u8>, String> {
    let font = FontRef::new(font).map_err(|e| e.to_string())?;
    let mut unicodes = IntSet::<u32>::empty();
    unicodes.extend(font.charmap().mappings().map(|(c, _)| c).filter(|c| !(0xE000..=0xF8FF).contains(c)));
    subset(&font, &unicodes)
}

/// `font` with the glyphs for `unicodes` only; layout features, hinting and the face's names are
/// kept, as craft-libs' `craft-fonts-build` subsets.
fn subset(font: &FontRef, unicodes: &IntSet<u32>) -> Result<Vec<u8>, String> {
    let mut name_ids = IntSet::<NameId>::empty();
    name_ids.insert_range(NameId::new(0)..=NameId::new(6));
    let mut languages = IntSet::<u16>::empty();
    languages.insert(0x0409);
    let plan = Plan::new(
        &IntSet::<GlyphId>::empty(),
        unicodes,
        font,
        SubsetFlags::default(),
        &IntSet::<Tag>::empty(),
        &IntSet::<Tag>::all(),
        &IntSet::<Tag>::all(),
        &name_ids,
        &languages,
    );
    subset_font(font, &plan).map_err(|e| e.to_string())
}
