//! Shelf assets and their preview renderers

use std::path::PathBuf;
use std::sync::Arc;

use egui::ColorImage;
use texturecraft_engine::compose::ImageRes;
use texturecraft_engine::compose::ImageStore;
use texturecraft_engine::core::{CurvatureMode, Generator, GeneratorKind, ProceduralKind, Source};
use texturecraft_engine::materials;
use texturecraft_engine::paint::BrushSettings;
use texturecraft_engine::paint::alphas::LibraryAlpha;
use texturecraft_engine::paint::presets::BrushPreset;
use texturecraft_engine::preview;

use crate::preview_image::{alpha_image, environment_image, image_preview, procedural_image, sphere_image, stroke_preview};

/// Larger brush preset files aren't read (the `brush.preset.load` command's limit)
#[cfg(not(target_arch = "wasm32"))]
const MAX_SAVED_BRUSH_BYTES: u64 = 1 << 20;

/// The asset a shelf tile previews
#[derive(Clone)]
pub enum ShelfPreview {
    /// A built-in plain material on a sphere
    Material(&'static str),
    /// Smart material rendering requires the worker's baked orb
    SmartMaterial(&'static str),
    /// Smart mask rendering requires the worker's baked orb
    SmartMask(&'static str),
    /// A mask generator at its defaults, rendered like a smart mask on the worker's baked orb
    Generator(GeneratorKind),
    /// A Curvature generator in `mode`, with only detail size `solo` (finest first) when given, rendered like [`ShelfPreview::Generator`]
    Curvature { mode: CurvatureMode, solo: Option<usize> },
    /// A generator as set, reading `images` (its image inputs by name), rendered like [`ShelfPreview::Generator`]
    GeneratorSet { generator: Box<Generator>, images: Vec<(String, Arc<ImageRes>)> },
    /// A library filter on a sample material on a sphere
    Filter(&'static str),
    /// A procedural pattern as a grayscale swatch
    Procedural(ProceduralKind),
    /// A library brush alpha, white on black
    Alpha(&'static LibraryAlpha),
    /// A brush preset's stroke along an S curve
    Brush(&'static BrushPreset),
    /// A brush preset file the user saved, its stroke along an S curve
    SavedBrush { path: PathBuf, settings: Option<Arc<BrushSettings>>, image: Option<Arc<ImageRes>> },
    /// An image resource by name
    Image(String, Arc<ImageRes>),
    /// A built-in lighting environment's panorama
    Environment(&'static str),
}

impl ShelfPreview {
    /// The Curvature generator [`ShelfPreview::Curvature`] renders
    pub fn curvature_generator(mode: CurvatureMode, solo: Option<usize>) -> Generator {
        let mut generator = Generator::new(GeneratorKind::Curvature);
        let mut detail = generator.detail.take().unwrap_or_default();
        detail.mode = mode;
        if let Some(solo) = solo {
            detail.weights = std::array::from_fn(|size| if size == solo { 1.0 } else { 0.0 });
        }
        generator.detail = Some(detail);
        generator
    }

    /// `generator` as set, with the images it reads from `store`
    pub fn generator_set(generator: &Generator, store: &ImageStore) -> ShelfPreview {
        // An image read in two slots goes once
        let mut images: Vec<(String, Arc<ImageRes>)> = Vec::new();
        for source in generator.sources() {
            if let Source::Image { name, .. } = source
                && let Some(image) = store.get(name)
                && !images.iter().any(|(taken, _)| taken == name)
            {
                images.push((name.clone(), image.clone()));
            }
        }

        ShelfPreview::GeneratorSet { generator: Box::new(generator.clone()), images }
    }

    /// Preview a brush saved only in the current session
    pub fn session_brush(name: &str, brush: &BrushSettings, images: &ImageStore) -> Self {
        let image = brush.alpha_image.as_ref().and_then(|image_name| images.get(image_name)).cloned();
        ShelfPreview::SavedBrush { path: session_brush_path(name), settings: Some(Arc::new(brush.clone())), image }
    }

    /// Smart materials preview on the orb, plain materials on a sphere
    pub fn material(id: &'static str) -> ShelfPreview {
        match materials::find(id) {
            Some(found) if found.smart => ShelfPreview::SmartMaterial(id),
            Some(_) | None => ShelfPreview::Material(id),
        }
    }

    /// The identity of the preview's picture, one per asset; what it shows now is its revision's
    /// (`AppThumbs::revision`), so a generator's settings or a saved brush's file are not part of it
    pub fn id(&self) -> String {
        match self {
            ShelfPreview::Material(id) => format!("mat:{id}"),
            ShelfPreview::SmartMaterial(id) => format!("smart-mat:{id}"),
            ShelfPreview::SmartMask(id) => format!("mask:{id}"),
            ShelfPreview::Generator(kind) => format!("generator:{kind:?}"),
            ShelfPreview::Curvature { mode, solo } => format!("curvature:{mode:?}:{solo:?}"),
            ShelfPreview::GeneratorSet { .. } => "generator-set".to_owned(),
            ShelfPreview::Filter(id) => format!("filter:{id}"),
            ShelfPreview::Procedural(kind) => format!("proc:{kind:?}"),
            ShelfPreview::Alpha(alpha) => format!("alpha:{}", alpha.id),
            ShelfPreview::Brush(preset) => format!("brush:{}", preset.id),
            ShelfPreview::SavedBrush { path, .. } => format!("saved-brush:{}", path.display()),
            ShelfPreview::Image(name, _) => format!("image:{name}"),
            ShelfPreview::Environment(name) => format!("environment:{name}"),
        }
    }

    /// Render a `size²` image; unknown assets return None
    /// Smart masks, generators and smart materials return None here because they render on the baked orb, and filters
    /// because they render on the app's preview device (`AppThumbs`)
    pub fn image(&self, size: usize) -> Option<ColorImage> {
        match self {
            ShelfPreview::Material(id) => Some(sphere_image(size, &preview::material(id, size)?)),
            ShelfPreview::SmartMask(_)
            | ShelfPreview::Generator(_)
            | ShelfPreview::Curvature { .. }
            | ShelfPreview::GeneratorSet { .. }
            | ShelfPreview::SmartMaterial(_)
            | ShelfPreview::Filter(_) => None,
            ShelfPreview::Procedural(kind) => Some(procedural_image(*kind, size)),
            ShelfPreview::Alpha(alpha) => Some(alpha_image(alpha, size)),
            ShelfPreview::Brush(preset) => Some(stroke_preview(&preset.applied(&BrushSettings::default()), size, None)),
            ShelfPreview::SavedBrush { settings, image, .. } => {
                let settings = settings.as_ref()?;
                if settings.alpha_image.is_some() && image.is_none() {
                    return None;
                }

                Some(stroke_preview(settings, size, image.as_deref()))
            }
            ShelfPreview::Image(_, image) => Some(image_preview(image, size)),
            ShelfPreview::Environment(name) => Some(environment_image(name, size)),
        }
    }
}

/// Library filter `id` on the sample sphere at `size²`; None for an unknown filter, the error when it failed (told
/// to the user unless the render was cancelled)
pub(crate) fn filter_image(
    id: &str,
    size: usize,
    device: Option<&dyn texturecraft_engine::composite_device::CompositeDevice>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Option<ColorImage>, String> {
    match preview::filter_with_cancel(id, size, device, cancel) {
        Ok(samples) => Ok(samples.map(|samples| sphere_image(size, &samples))),
        Err(error) => {
            if !cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                crate::preview_device::report_error(id, &error);
            }

            Err(error.to_string())
        }
    }
}

/// A cache key for a preset without a file
pub(crate) fn session_brush_path(name: &str) -> PathBuf {
    PathBuf::from(format!("memory:{name}"))
}

/// A saved brush preset's settings; None when the file can't be read (or in the browser, which has no files)
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_saved_brush(path: &std::path::Path) -> Option<Arc<BrushSettings>> {
    use std::io::Read as _;

    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|file| file.take(MAX_SAVED_BRUSH_BYTES + 1).read_to_end(&mut bytes)).ok()?;
    if bytes.len() as u64 > MAX_SAVED_BRUSH_BYTES {
        return None;
    }

    serde_json::from_slice::<texturecraft_engine::brush_preset_cmds::UserBrush>(&bytes)
        .map(|preset| preset.brush)
        .or_else(|_| serde_json::from_slice::<BrushSettings>(&bytes))
        .ok()
        .map(|settings| Arc::new(settings.sanitized()))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn read_saved_brush(_: &std::path::Path) -> Option<Arc<BrushSettings>> {
    None
}

/// What a generator preview depends on: its settings and which images it reads
pub(crate) fn settings_hash(generator: &Generator, images: &[(String, Arc<ImageRes>)]) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(generator).unwrap_or_default().hash(&mut hasher);
    for (name, image) in images {
        name.hash(&mut hasher);
        Arc::as_ptr(image).hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use craft::ui::primitives::{ThumbRequest, ThumbSource};
    use texturecraft_engine::core::TextureLayer;

    use super::*;
    use crate::thumbs::{AppThumbKey, Thumbs};

    #[test]
    fn a_generator_preview_is_keyed_by_its_settings_and_reads_an_image_once() {
        let thumbs = Thumbs::new(&egui::Context::default(), Arc::default());
        let image = Arc::new(ImageRes::new(1, 1, vec![[0.5; 4]], false));
        let store: ImageStore = [("grunge.png".to_owned(), image)].into();
        let dirt = |grunge: Option<&str>, invert| Generator { grunge: grunge.map(Source::image), micro: None, invert, ..Generator::new(GeneratorKind::Dirt) };
        let revision = |generator: &Generator| {
            let key = AppThumbKey::generator_preview(1, ShelfPreview::generator_set(generator, &store));
            thumbs.source.revision(&key, &ThumbRequest::for_cell(32.0, 1.0)).get()
        };

        let plain = revision(&dirt(None, false));
        assert_eq!(plain, revision(&dirt(None, false)), "the same settings share a picture");
        assert_ne!(plain, revision(&dirt(None, true)), "another setting is another picture");
        assert_ne!(plain, revision(&dirt(Some("grunge.png"), false)), "so is an image read");

        let mut both = dirt(Some("grunge.png"), false);
        both.texture = Some(Box::new(TextureLayer { source: Some(Source::image("grunge.png")), ..TextureLayer::default() }));
        let ShelfPreview::GeneratorSet { images, .. } = ShelfPreview::generator_set(&both, &store) else { panic!("a generator preview") };
        assert_eq!(images.len(), 1, "an image in two slots goes once");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn named_brush_files_render_their_saved_settings() {
        use texturecraft_engine::brush_preset_cmds::UserBrush;

        let path = std::env::temp_dir().join(format!("tc-named-preview-{}.tcbrush", std::process::id()));
        let mut brush = BrushSettings::default();
        brush.size = 0.07;
        let preset = UserBrush { name: "Ink".into(), brush: brush.clone(), channels: None, file: None };
        std::fs::write(&path, serde_json::to_vec(&preset).unwrap()).unwrap();

        let loaded = read_saved_brush(&path).unwrap();
        assert_eq!(loaded.size, brush.size);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn saved_brush_preview_uses_its_project_image_alpha() {
        let settings = BrushSettings { alpha_image: Some("alpha.png".into()), ..BrushSettings::default() };
        let transparent = Arc::new(ImageRes::new(2, 2, vec![[1.0, 1.0, 1.0, 0.0]; 4], false));
        let preview = ShelfPreview::SavedBrush { path: PathBuf::from("brush.tcbrush"), settings: Some(Arc::new(settings.clone())), image: Some(transparent) };

        assert!(preview.image(64).is_some_and(|image| image.pixels.iter().all(|pixel| pixel.r() == 0)));
        let missing = ShelfPreview::SavedBrush { path: PathBuf::from("brush.tcbrush"), settings: Some(Arc::new(settings)), image: None };
        assert!(missing.image(64).is_none());
    }
}
