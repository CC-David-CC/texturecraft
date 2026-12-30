//! The app's pictures: shelf, picker and brush previews, smart material orbs, the stencil overlay and the ID map
//! previews. One [`ThumbSource`], [`AppThumbs`], versions and makes them over three framework stores: `pictures`,
//! the tiled `stencil` overlay and the pixel-exact `id_maps`.

use std::any::Any;
use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use craft::host::queue::Cancel;
use craft::ui::contract::{MemoKey, MemoProps};
use craft::ui::display::Picture;
use craft::ui::list::ThumbAspect;
use craft::ui::primitives::{
    ContentPainterCx, LoadFailure, LoadedPicture, Priority, Revision, TextureStoreOptions, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails,
};
use craft::ui::runtime::env::Label;
use egui::{Color32, ColorImage, Context, Painter, Pos2, Rect, TextureId, TextureOptions};
use texturecraft_engine::Session;
use texturecraft_engine::compose::{BakedMaps, ImageRes, ImageStore};
use texturecraft_engine::core::{BakedMap, LayerId};
use texturecraft_engine::orb_preview::{MAX_PREVIEW_SIZE_PX, OrbPreview};
use texturecraft_engine::paint::{BrushAlpha, BrushSettings};
use texturecraft_engine::texel::linear_to_srgb;

use crate::brush_pictures::BrushPicture;
use crate::mask_preview_image::mask_preview_image;
use crate::material_preview_image::material_preview_image;
use crate::orb_material::OrbMaterial;
use crate::orb_shape::OrbShape;
use crate::preview_device::PreviewDevice;
use crate::preview_image::{aces, shade};
use crate::shelf_preview::{ShelfPreview, filter_image, read_saved_brush, settings_hash};
use crate::user_activity::UserActivity;

/// Renders on the UI thread per pass in the pictures store: the cheap shelf swatches, two a frame as they always went
const RENDERS_PER_PASS: usize = 2;
/// Largest stencil overlay side in pixels
const STENCIL_MAX_SIDE_PX: u32 = 1024;
/// The revision of a picture whose input never changes (a built-in asset)
const BUILT_IN: Revision = Revision::new(0);

/// Names a store: its textures' debug names start with the text as written, so `stencil:` counts the overlay's
/// textures (`tests/it/stencil.rs`).
#[derive(Hash)]
struct StoreName(&'static str);

impl Debug for StoreName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

/// What an [`AppThumbKey`] shows, with every input its picture is made from.
#[derive(Clone)]
pub(crate) enum AppPicture {
    /// A shelf or picker asset.
    Shelf(ShelfPreview),
    /// The stencil overlay of an image resource.
    Stencil(Arc<ImageRes>),
    /// A texture set's ID mesh map and its width in texels, its colours as stored.
    IdMap(Arc<Vec<f32>>, u32),
    /// A picture the user picked as an asset's preview.
    Custom(PathBuf),
    /// A brush picture of the brush panels.
    Brush(BrushPicture),
    /// A material on the preview orb, its coverage as alpha.
    Orb(Arc<OrbMaterial>),
}

/// The key of one shown picture: its identity `id`, and the inputs that make it. Two keys of one `id` are the same
/// picture, whatever their inputs: the inputs make the revision, so a changed input replaces the picture and the last
/// one stands in while the next renders.
#[derive(Clone)]
pub(crate) struct AppThumbKey {
    id: Arc<str>,
    picture: AppPicture,
    /// The generator effect a generator preview belongs to: its picture goes with the effect and with the project.
    effect: Option<u64>,
    /// How urgently its picture is asked for: a tile's rendering, or more for the hover tip, which the user waits on
    priority: Priority,
}

/// How much more urgent the hover preview is than a tile's picture
const HOVER_PRIORITY_BOOST: u32 = 50;

impl PartialEq for AppThumbKey {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for AppThumbKey {}

impl Hash for AppThumbKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl MemoProps for AppThumbKey {
    fn key(&self, key: &mut MemoKey) {
        key.write(self.id.as_bytes());
    }
}

impl AppThumbKey {
    fn new(id: String, picture: AppPicture) -> Self {
        AppThumbKey { id: id.into(), picture, effect: None, priority: Priority::VISIBLE }
    }

    /// The tile picture of a shelf or picker asset.
    pub(crate) fn shelf(preview: ShelfPreview) -> Self {
        AppThumbKey::new(preview.id(), AppPicture::Shelf(preview))
    }

    /// The enlarged picture of a shelf asset in its hover tip.
    // PLAN: not in as.A9; a store keeps one picture per key, so the hover tip (assets-w4) needs a key apart from the
    // tile's, or the tile and the tip would replace each other's picture every frame
    pub(crate) fn hover(preview: ShelfPreview) -> Self {
        AppThumbKey {
            priority: Priority(Priority::VISIBLE.0 + HOVER_PRIORITY_BOOST),
            ..AppThumbKey::new(format!("hover:{}", preview.id()), AppPicture::Shelf(preview))
        }
    }

    /// The preview of generator `effect` as set (`preview` a [`ShelfPreview::GeneratorSet`] or
    /// [`ShelfPreview::Curvature`]): one key per shown preview, so the last finished picture stands in while the next
    /// renders.
    pub(crate) fn generator_preview(effect: u64, preview: ShelfPreview) -> Self {
        AppThumbKey { effect: Some(effect), ..AppThumbKey::new(format!("generator-preview:{effect}"), AppPicture::Shelf(preview)) }
    }

    /// The enlarged preview window of generator `effect` as set: a picture of its own, so the window and the small
    /// preview do not replace each other's picture.
    pub(crate) fn generator_window(effect: u64, preview: ShelfPreview) -> Self {
        AppThumbKey { effect: Some(effect), ..AppThumbKey::new(format!("generator-window:{effect}"), AppPicture::Shelf(preview)) }
    }

    /// The stencil overlay of `image`.
    pub(crate) fn stencil(image: &Arc<ImageRes>) -> Self {
        AppThumbKey::new("stencil".to_owned(), AppPicture::Stencil(Arc::clone(image)))
    }

    /// The preview of texture set `set`'s ID mesh map; None while it has none.
    // PLAN: as.A9 gives `id_map(set, &Arc<Vec<f32>>)`; the map alone lacks its width, so properties-w16 passes the
    // texture set's `BakedMaps`
    pub(crate) fn id_map(set: usize, baked: &BakedMaps) -> Option<Self> {
        let map = baked.maps.get(&BakedMap::Id)?;
        Some(AppThumbKey::new(format!("id-map:{set}"), AppPicture::IdMap(Arc::clone(map), baked.resolution)))
    }

    /// The picture at `file` as an asset's custom preview (its centred square).
    pub(crate) fn custom(file: &Path) -> Self {
        AppThumbKey::new(format!("custom:{}", file.display()), AppPicture::Custom(file.to_path_buf()))
    }

    /// A brush picture of the brush panels, one per `place` and kind of picture: two brush pictures shown at once
    /// would otherwise replace each other's picture every frame (the Orientation stamp and the jitter strip of one
    /// sheet flickered between each other).
    pub(crate) fn brush(picture: BrushPicture, place: impl Hash + Debug) -> Self {
        AppThumbKey::new(format!("brush-picture:{place:?}:{}", picture.kind()), AppPicture::Brush(picture))
    }

    /// `material` on the preview orb, one picture per `place`.
    pub(crate) fn orb(material: Arc<OrbMaterial>, place: impl Hash + Debug) -> Self {
        AppThumbKey::new(format!("orb:{place:?}"), AppPicture::Orb(material))
    }

    /// Whether the picture is made on the baked orb or the composite device, which the idle gate holds on the browser.
    #[cfg(target_arch = "wasm32")]
    fn on_worker(&self) -> bool {
        matches!(
            &self.picture,
            AppPicture::Orb(_)
                | AppPicture::Shelf(
                    ShelfPreview::SmartMask(_)
                        | ShelfPreview::Generator(_)
                        | ShelfPreview::Curvature { .. }
                        | ShelfPreview::GeneratorSet { .. }
                        | ShelfPreview::SmartMaterial(_)
                        | ShelfPreview::Filter(_)
                )
        )
    }

    /// Whether the picture still shows something of `session`: a resource, stencil or bake it shows is current, and
    /// a generator preview's effect is still in the same project.
    fn lives_in(&self, session: &Session, project_changed: bool) -> bool {
        let owner_lives = self.effect.is_none_or(|effect| !project_changed && session.doc.project.effect(LayerId(effect)).is_some());
        owner_lives
            && match &self.picture {
                AppPicture::Shelf(ShelfPreview::Image(name, image)) => is_current(session, name, image),
                AppPicture::Shelf(ShelfPreview::GeneratorSet { images, .. }) => {
                    !project_changed && images.iter().all(|(name, image)| is_current(session, name, image))
                }
                AppPicture::Stencil(image) => {
                    session.tool.stencil.as_ref().and_then(|stencil| session.images.get(&stencil.image)).is_some_and(|current| Arc::ptr_eq(current, image))
                }
                AppPicture::IdMap(map, _) => (0..session.doc.project.texture_sets.len())
                    .any(|set| session.baked(set).and_then(|baked| baked.maps.get(&BakedMap::Id)).is_some_and(|current| Arc::ptr_eq(current, map))),
                AppPicture::Shelf(_) | AppPicture::Custom(_) | AppPicture::Brush(_) | AppPicture::Orb(_) => true,
            }
    }
}

/// Whether `session`'s resource `name` is `image` itself.
fn is_current(session: &Session, name: &str, image: &Arc<ImageRes>) -> bool {
    session.images.get(name).is_some_and(|current| Arc::ptr_eq(current, image))
}

/// The address of `value`'s allocation: a pointer identity, leased through a `Weak` while a picture refers to it.
fn address<T>(value: &Arc<T>) -> usize {
    Arc::as_ptr(value).addr()
}

/// The address of the stencil's image, 0 without a stencil.
fn stencil_address(session: &Session) -> usize {
    session.tool.stencil.as_ref().and_then(|stencil| session.images.get(&stencil.image)).map_or(0, address)
}

/// A lease on `images` that keeps their addresses from being reused without keeping the images.
fn lease<'a>(images: impl IntoIterator<Item = &'a Arc<ImageRes>>) -> Option<Arc<dyn Any + Send + Sync>> {
    let weak: Vec<Weak<ImageRes>> = images.into_iter().map(Arc::downgrade).collect();
    if weak.is_empty() { None } else { Some(Arc::new(weak)) }
}

/// What the project looked like at the last [`Thumbs::sync`] that saw it change.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    project: u64,
    revision: u64,
    stencil: usize,
}

/// The project as [`AppThumbs`] reads it between syncs.
#[derive(Default)]
struct Snapshot {
    seen: Option<Seen>,
    /// The project's images, which saved brushes read their alpha from
    images: ImageStore,
}

/// The app's [`ThumbSource`]: every picture is made from its key's inputs, and the few that depend on more (saved
/// brush files, the project's images, the open project) read them here.
pub(crate) struct AppThumbs {
    /// The baked orb the smart masks, generators and smart materials render on; the pictures store has one lane, so
    /// one job holds it at a time
    shape: Arc<Mutex<OrbShape>>,
    /// Pictures start only while the user is idle
    activity: Arc<UserActivity>,
    /// Bumped by [`Thumbs::refresh_saved_files`]: the user's saved files may have changed on disk
    files: AtomicU64,
    /// Each saved brush file's settings, read once per refresh when its picture is first asked for; None for an
    /// unreadable file
    brushes: Mutex<HashMap<PathBuf, Option<Arc<BrushSettings>>>>,
    snapshot: Mutex<Snapshot>,
    /// The pictures are frozen ([`Thumbs::hold`])
    held: AtomicBool,
    /// The device the smart material and filter pictures composite on, read when a job runs
    device: PreviewDevice,
}

impl AppThumbs {
    fn new(activity: Arc<UserActivity>) -> Self {
        AppThumbs {
            device: PreviewDevice::default(),
            shape: Arc::default(),
            activity,
            files: AtomicU64::new(0),
            brushes: Mutex::default(),
            snapshot: Mutex::default(),
            held: AtomicBool::new(false),
        }
    }

    fn files(&self) -> u64 {
        self.files.load(Ordering::Acquire)
    }

    fn snapshot(&self) -> MutexGuard<'_, Snapshot> {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The open project's id, 0 before the first sync
    fn project(&self) -> u64 {
        self.snapshot().seen.map_or(0, |seen| seen.project)
    }

    /// Takes in `session` when it changed since the last call; Some(whether another project replaced the last one)
    fn observe(&self, session: &Session) -> Option<bool> {
        let seen = Seen { project: session.project_id, revision: session.revision, stencil: stencil_address(session) };
        let mut snapshot = self.snapshot();
        if snapshot.seen == Some(seen) {
            return None;
        }

        let project_changed = snapshot.seen.is_some_and(|previous| previous.project != seen.project);
        snapshot.seen = Some(seen);
        snapshot.images = session.images.clone();
        Some(project_changed)
    }

    /// A saved brush's settings (`payload`'s for a brush held in memory, else its file's, read once per refresh) and
    /// its image alpha (`image`, else the project's image the settings name)
    fn saved_brush(
        &self,
        path: &Path,
        payload: Option<&Arc<BrushSettings>>,
        image: Option<&Arc<ImageRes>>,
    ) -> (Option<Arc<BrushSettings>>, Option<Arc<ImageRes>>) {
        let settings = match payload {
            Some(settings) => Some(Arc::clone(settings)),
            None => self.brushes.lock().unwrap_or_else(PoisonError::into_inner).entry(path.to_path_buf()).or_insert_with(|| read_saved_brush(path)).clone(),
        };
        let image = image.cloned().or_else(|| {
            let name = settings.as_ref()?.alpha_image.as_ref()?;
            self.snapshot().images.get(name).cloned()
        });
        (settings, image)
    }

    fn shelf_revision(&self, preview: &ShelfPreview) -> Revision {
        match preview {
            // The same settings in another project are another picture: the project's mesh maps feed it
            ShelfPreview::GeneratorSet { generator, images } => Revision::of(&(self.project(), settings_hash(generator, images))),
            ShelfPreview::Curvature { mode, solo } => Revision::of(&format!("{mode:?}:{solo:?}")),
            ShelfPreview::SavedBrush { path, settings, image } => {
                let (_, image) = self.saved_brush(path, settings.as_ref(), image.as_ref());
                let in_memory = settings.as_ref().map(|settings| serde_json::to_string(settings.as_ref()).unwrap_or_default());
                Revision::of(&(path, self.files(), in_memory, image.as_ref().map_or(0, address)))
            }
            ShelfPreview::Image(_, image) => Revision::of(&address(image)),
            ShelfPreview::Material(_)
            | ShelfPreview::SmartMaterial(_)
            | ShelfPreview::SmartMask(_)
            | ShelfPreview::Generator(_)
            | ShelfPreview::Filter(_)
            | ShelfPreview::Procedural(_)
            | ShelfPreview::Alpha(_)
            | ShelfPreview::Brush(_)
            | ShelfPreview::Environment(_) => BUILT_IN,
        }
    }

    /// A job that waits for the user to be idle, then runs `work`; a job cancelled while it waits makes nothing
    fn later(&self, work: impl FnOnce(&Cancel) -> Result<LoadedPicture, LoadFailure> + Send + 'static) -> ThumbRender {
        let activity = Arc::clone(&self.activity);
        ThumbRender::Later(Box::new(move |cancel: &Cancel| if idle(&activity, cancel) { work(cancel) } else { Ok(LoadedPicture::Blank) }))
    }

    /// [`later`](Self::later) on the baked orb; a failed bake leaves the picture blank
    fn on_orb(&self, draw: impl FnOnce(&mut OrbPreview, &Cancel) -> Result<Option<ColorImage>, LoadFailure> + Send + 'static) -> ThumbRender {
        let shape = Arc::clone(&self.shape);
        self.later(move |cancel| {
            let mut shape = shape.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(orb) = shape.get() else { return Ok(LoadedPicture::Blank) };

            draw(orb, cancel).map(picture_or_blank)
        })
    }

    fn render_shelf(&self, preview: &ShelfPreview, side: usize) -> ThumbRender {
        // The orb camera renders no larger than its allocation limit; a larger picture is that render scaled up
        let side = if on_the_orb(preview) { side.min(MAX_PREVIEW_SIZE_PX) } else { side };
        match preview {
            ShelfPreview::SmartMask(id) => {
                let id = *id;
                self.on_orb(move |orb, _| Ok(orb.mask(id, side).map(|pixels| mask_preview_image(side, &pixels))))
            }
            ShelfPreview::Generator(kind) => {
                let kind = *kind;
                self.on_orb(move |orb, _| Ok(orb.generator(kind, side).map(|pixels| mask_preview_image(side, &pixels))))
            }
            ShelfPreview::Curvature { mode, solo } => {
                let generator = ShelfPreview::curvature_generator(*mode, *solo);
                self.on_orb(move |orb, _| Ok(orb.generator_of(generator, side).map(|pixels| mask_preview_image(side, &pixels))))
            }
            ShelfPreview::GeneratorSet { generator, images } => {
                let (generator, images) = (generator.as_ref().clone(), images.clone());
                self.on_orb(move |orb, _| Ok(orb.generator_reading(generator, &images, side).map(|pixels| mask_preview_image(side, &pixels))))
            }
            ShelfPreview::SmartMaterial(id) => {
                let (id, device) = (*id, self.device.clone());
                self.on_orb(move |orb, cancel| {
                    orb.set_composite_device(device.current());
                    match orb.material_with_cancel(id, side, Some(cancel.flag())) {
                        Ok(pixels) => Ok(pixels.map(|pixels| material_preview_image(side, &pixels))),
                        // The tile stays empty; the user was told through a notice unless the job was cancelled
                        Err(error) => {
                            if !cancel.is_cancelled() {
                                crate::preview_device::report_error(id, &error);
                            }

                            Ok(None)
                        }
                    }
                })
            }

            // A cold filter pipeline compiles on the lane, so opening the filters never waits for it
            ShelfPreview::Filter(id) => {
                let (id, device) = (*id, self.device.clone());
                self.later(move |cancel| {
                    let device = device.current();
                    match filter_image(id, side, device.as_deref(), Some(cancel.flag())) {
                        Ok(image) => Ok(picture_or_blank(image)),
                        // A failed filter settles as an empty picture, not a pending one; `filter_image` told the user
                        Err(_) => Ok(LoadedPicture::Blank),
                    }
                })
            }
            ShelfPreview::SavedBrush { path, settings, image } => {
                let (settings, image) = self.saved_brush(path, settings.as_ref(), image.as_ref());
                let resolved = ShelfPreview::SavedBrush { path: path.clone(), settings, image };
                self.later(move |_| Ok(picture_or_blank(resolved.image(side))))
            }
            ShelfPreview::Material(_)
            | ShelfPreview::Procedural(_)
            | ShelfPreview::Alpha(_)
            | ShelfPreview::Brush(_)
            | ShelfPreview::Image(..)
            | ShelfPreview::Environment(_) => preview.image(side).map_or(ThumbRender::Blank, ThumbRender::Ready),
        }
    }
}

/// Whether `preview` renders on the orb camera, whose allocation limit bounds its size
fn on_the_orb(preview: &ShelfPreview) -> bool {
    matches!(
        preview,
        ShelfPreview::SmartMask(_)
            | ShelfPreview::Generator(_)
            | ShelfPreview::Curvature { .. }
            | ShelfPreview::GeneratorSet { .. }
            | ShelfPreview::SmartMaterial(_)
    )
}

impl ThumbSource<AppThumbKey> for AppThumbs {
    fn revision_guard(&self, key: &AppThumbKey, _: &ThumbRequest) -> Option<Arc<dyn Any + Send + Sync>> {
        match &key.picture {
            AppPicture::Shelf(ShelfPreview::Image(_, image)) | AppPicture::Stencil(image) => lease([image]),
            AppPicture::Shelf(ShelfPreview::GeneratorSet { images, .. }) => lease(images.iter().map(|(_, image)| image)),
            AppPicture::Shelf(ShelfPreview::SavedBrush { path, settings, image }) => {
                let (_, image) = self.saved_brush(path, settings.as_ref(), image.as_ref());
                lease(image.as_ref())
            }
            AppPicture::IdMap(map, _) => Some(Arc::new(Arc::downgrade(map))),
            AppPicture::Brush(picture) => picture.guard(),
            AppPicture::Orb(material) => lease(&material.held_images()),
            AppPicture::Shelf(_) | AppPicture::Custom(_) => None,
        }
    }

    fn revision(&self, key: &AppThumbKey, _: &ThumbRequest) -> Revision {
        match &key.picture {
            AppPicture::Shelf(preview) => self.shelf_revision(preview),
            AppPicture::Stencil(image) => Revision::of(&address(image)),
            AppPicture::IdMap(map, _) => Revision::of(&address(map)),
            AppPicture::Custom(file) => Revision::of(&(file, self.files())),
            AppPicture::Brush(picture) => picture.revision(),
            AppPicture::Orb(material) => material.revision(),
        }
    }

    fn render(&self, key: &AppThumbKey, request: &ThumbRequest) -> ThumbRender {
        let side = request.side.max(1);
        match &key.picture {
            AppPicture::Shelf(preview) => self.render_shelf(preview, side as usize),
            AppPicture::Stencil(image) => {
                let image = Arc::clone(image);
                ThumbRender::Later(Box::new(move |_: &Cancel| Ok(LoadedPicture::Image(stencil_image(&image, side)))))
            }
            AppPicture::IdMap(map, width) => ThumbRender::Ready(id_map_image(map, *width, side)),
            AppPicture::Custom(file) => {
                let file = file.clone();
                ThumbRender::Later(Box::new(move |_: &Cancel| custom_image(&file)))
            }
            AppPicture::Brush(picture) => picture.render(request),
            AppPicture::Orb(material) => {
                let material = Arc::clone(material);
                self.later(move |_| Ok(LoadedPicture::Image(crate::material_orb::render(&material, side as usize))))
            }
        }
    }
}

/// Waits on a lane until the user is idle; false when the job was cancelled first
#[cfg(not(target_arch = "wasm32"))]
fn idle(activity: &UserActivity, cancel: &Cancel) -> bool {
    activity.wait_until_idle(Some(cancel.flag()))
}

/// The browser runs jobs on the UI thread, which must not wait: [`Thumbs::sync`] holds the pictures while the user works
#[cfg(target_arch = "wasm32")]
fn idle(_: &UserActivity, cancel: &Cancel) -> bool {
    !cancel.is_cancelled()
}

fn picture_or_blank(image: Option<ColorImage>) -> LoadedPicture {
    image.map_or(LoadedPicture::Blank, LoadedPicture::Image)
}

/// `image` at its own aspect, its longer side `side` at most and never enlarged
fn stencil_image(image: &ImageRes, side: u32) -> ColorImage {
    let scale = (side.min(STENCIL_MAX_SIDE_PX) as f32 / image.width.max(image.height).max(1) as f32).min(1.0);
    let (w, h) = (((image.width as f32 * scale) as usize).max(1), ((image.height as f32 * scale) as usize).max(1));
    let encode = |value: f32| if image.srgb { (value.clamp(0.0, 1.0) * 255.0) as u8 } else { (linear_to_srgb(value) * 255.0) as u8 };
    let mut picture = ColorImage::filled([w, h], Color32::TRANSPARENT);
    for y in 0..h {
        for x in 0..w {
            let sample = image.sample((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            picture.pixels[y * w + x] =
                Color32::from_rgba_unmultiplied(encode(sample[0]), encode(sample[1]), encode(sample[2]), (sample[3].clamp(0.0, 1.0) * 255.0) as u8);
        }
    }
    picture
}

/// An ID map `width` texels wide, its colours as stored, its longer side `side`; texels are taken whole (the store
/// samples it `NEAREST`)
fn id_map_image(map: &[f32], width: u32, side: u32) -> ColorImage {
    let components = BakedMap::Id.components();
    let width = width.max(1) as usize;
    let height = map.len() / (width * components);
    if height == 0 {
        return ColorImage::filled([1, 1], Color32::TRANSPARENT);
    }

    let scale = side as f32 / width.max(height) as f32;
    let (w, h) = (((width as f32 * scale).round() as usize).max(1), ((height as f32 * scale).round() as usize).max(1));
    let mut picture = ColorImage::filled([w, h], Color32::TRANSPARENT);
    for (index, pixel) in picture.pixels.iter_mut().enumerate() {
        let texel_x = ((((index % w) as f32 + 0.5) / w as f32 * width as f32) as usize).min(width - 1);
        let texel_y = ((((index / w) as f32 + 0.5) / h as f32 * height as f32) as usize).min(height - 1);
        let start = (texel_y * width + texel_x) * components;
        if let Some([red, green, blue]) = map.get(start..start + 3).and_then(|rgb| <[f32; 3]>::try_from(rgb).ok()) {
            let [red, green, blue] = [red, green, blue].map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8);
            *pixel = Color32::from_rgb(red, green, blue);
        }
    }
    picture
}

/// The centred square of the picture at `file`
fn custom_image(file: &Path) -> Result<LoadedPicture, LoadFailure> {
    if !file.exists() {
        return Err(LoadFailure::Missing);
    }

    let image = crate::shelf_custom_preview::square(&image::open(file).map_err(|_| LoadFailure::Unreadable)?);
    let size = [image.width() as usize, image.height() as usize];
    Ok(LoadedPicture::Image(ColorImage::from_rgba_unmultiplied(size, image.as_raw())))
}

/// The lanes and jobs a store's `Later` pictures run on: the app's file-work threads
#[cfg(not(target_arch = "wasm32"))]
fn on_lanes(options: ThumbnailOptions, lanes: usize) -> ThumbnailOptions {
    options.lanes(lanes).jobs(Arc::new(crate::file_jobs::FileWorkJobs))
}

/// The browser has no threads: a store runs one job per frame on the UI thread
#[cfg(target_arch = "wasm32")]
fn on_lanes(options: ThumbnailOptions, _: usize) -> ThumbnailOptions {
    options.lanes(0)
}

/// The app's pictures: the stores and the source that makes their pictures. Cloning shares them, so a painter that
/// must own its handle can.
#[derive(Clone)]
pub(crate) struct Thumbs {
    /// Shelf, picker, brush and orb pictures
    pub(crate) pictures: Thumbnails<AppThumbKey>,
    /// The stencil overlay, sampled repeating: the tiled stencil reads uv outside 0..1
    pub(crate) stencil: Thumbnails<AppThumbKey>,
    /// ID mesh map previews, texel for texel
    pub(crate) id_maps: Thumbnails<AppThumbKey>,
    /// Versions and makes every picture of the three stores
    pub(crate) source: Arc<AppThumbs>,
    /// The browser runs jobs on the UI thread, so the pictures made on the orb or the device sit in a store of their
    /// own that is held while the user works; the cheap swatches and brush pictures in `pictures` never wait.
    #[cfg(target_arch = "wasm32")]
    workers: Thumbnails<AppThumbKey>,
    ctx: Context,
}

impl Thumbs {
    /// The app's picture stores in `ctx`; the orb, device and file pictures start only while `activity` is clear.
    pub(crate) fn new(ctx: &Context, activity: Arc<UserActivity>) -> Self {
        Self::with_stencil_queue(ctx, activity, on_lanes(ThumbnailOptions::new(), 1))
    }

    /// The stencil queue can run between test frames with the same texture settings as the app.
    pub(crate) fn with_stencil_queue(ctx: &Context, activity: Arc<UserActivity>, stencil: ThumbnailOptions) -> Self {
        let orb_side = u32::try_from(MAX_PREVIEW_SIZE_PX).unwrap_or(u32::MAX);

        // One lane: the orb pictures share one baked orb
        let pictures = on_lanes(ThumbnailOptions::new().max_side(orb_side).renders_per_pass(RENDERS_PER_PASS), 1);
        let stencil = stencil.max_side(STENCIL_MAX_SIDE_PX).store(TextureStoreOptions::thumbnails().filter(TextureOptions::LINEAR_REPEAT));
        let id_maps = ThumbnailOptions::new().store(TextureStoreOptions::thumbnails().filter(TextureOptions::NEAREST));
        Thumbs {
            pictures: Thumbnails::in_context(ctx, StoreName("thumbs:pictures"), pictures),
            stencil: Thumbnails::in_context(ctx, StoreName("stencil:overlay"), stencil),
            id_maps: Thumbnails::in_context(ctx, StoreName("id-map:previews"), id_maps),
            #[cfg(target_arch = "wasm32")]
            workers: Thumbnails::in_context(
                ctx,
                StoreName("thumbs:workers"),
                on_lanes(ThumbnailOptions::new().max_side(orb_side).renders_per_pass(RENDERS_PER_PASS), 1),
            ),
            source: Arc::new(AppThumbs::new(activity)),
            ctx: ctx.clone(),
        }
    }

    /// The device the app's previews composite on: the app sets it each frame, and the layer pictures and histograms
    /// read it too.
    pub(crate) fn preview_device(&self) -> &PreviewDevice {
        &self.source.device
    }

    /// Every store.
    fn stores(&self) -> Vec<&Thumbnails<AppThumbKey>> {
        let stores = vec![&self.pictures, &self.stencil, &self.id_maps];
        #[cfg(target_arch = "wasm32")]
        let stores = {
            let mut stores = stores;
            stores.push(&self.workers);
            stores
        };
        stores
    }

    /// The store that keeps `key`'s picture
    fn store(&self, key: &AppThumbKey) -> &Thumbnails<AppThumbKey> {
        match key.picture {
            AppPicture::Stencil(_) => &self.stencil,
            AppPicture::IdMap(..) => &self.id_maps,
            #[cfg(target_arch = "wasm32")]
            _ if key.on_worker() => &self.workers,
            _ => &self.pictures,
        }
    }

    /// A `Picture` of `key`, named `label`; a brush picture takes its kind's aspect.
    pub(crate) fn picture(&self, label: impl Into<Label>, key: AppThumbKey) -> Picture<'_> {
        let aspect = match &key.picture {
            AppPicture::Brush(picture) => Some(ThumbAspect::from_ratio(picture.aspect())),
            _ => None,
        };
        let store = self.store(&key);
        let priority = key.priority;

        let picture = Picture::rendered(label, key, store, &*self.source).priority(priority);
        match aspect {
            Some(aspect) => picture.aspect(aspect),
            None => picture,
        }
    }

    /// Paints `key`'s picture fitted into `rect`; false when there is nothing to paint, and the caller paints its own tile.
    pub(crate) fn paint(&self, cx: &ContentPainterCx, rect: Rect, key: &AppThumbKey) -> bool {
        self.store(key).paint_cell(cx, rect, &*self.source, key, None)
    }

    /// The texture of `key`'s picture for a cell `points` wide, asked at `priority`; None until one is ready.
    pub(crate) fn texture(&self, ctx: &Context, key: &AppThumbKey, points: f32, priority: Priority) -> Option<TextureId> {
        let request = ThumbRequest::for_cell(points, ctx.pixels_per_point());
        self.store(key).state(ctx, &*self.source, key, &request, priority).shown().map(|texture| texture.id)
    }

    /// The user's saved files may have changed on disk: their pictures are made again, reading the files anew.
    pub(crate) fn refresh_saved_files(&self) {
        self.source.files.fetch_add(1, Ordering::AcqRel);
        self.source.brushes.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Follows `session`, once per frame: the pictures start nothing while the user works, and when the project
    /// changed, pictures of removed or replaced resources, bakes, stencils and generators go.
    pub(crate) fn sync(&self, session: &Session) {
        // Native jobs wait for idle on their lane
        // Hold the browser's worker store during input because its jobs run on the UI thread
        let held = self.source.held.load(Ordering::Acquire);
        self.pictures.hold(held);
        #[cfg(target_arch = "wasm32")]
        self.workers.hold(held || self.source.activity.is_active());

        let Some(project_changed) = self.source.observe(session) else { return };

        for store in self.stores() {
            store.retain(&self.ctx, |key| key.lives_in(session, project_changed));
        }
    }

    /// Freezes every picture while `on`: nothing renders and the shown pictures stay.
    pub(crate) fn hold(&self, on: bool) {
        self.source.held.store(on, Ordering::Release);
        for store in self.stores() {
            store.hold(on);
        }
    }
}

/// Metallic and roughness of a sphere drawn without a material's own values
pub(crate) const SPHERE_DEFAULT_METALLIC: f32 = 0.0;
pub(crate) const SPHERE_DEFAULT_ROUGHNESS: f32 = 0.5;

/// Rings and segments per ring of a drawn sphere's mesh
const SPHERE_RINGS: usize = 10;
const SPHERE_SEGMENTS: usize = 28;

/// Exposure applied to a drawn sphere's shading before tone mapping
const SPHERE_EXPOSURE: f32 = 1.4;

/// A small shaded sphere of `base` color with the material's `metallic` and `roughness` (0..1), drawn with a
/// vertex-colored mesh
pub fn paint_material_sphere(painter: &Painter, center: Pos2, radius: f32, base: [f32; 3], metallic: f32, roughness: f32) {
    let color = |dx: f32, dy: f32| {
        let distance_squared = (dx * dx + dy * dy).min(1.0);
        let normal = [dx, dy, (1.0 - distance_squared).sqrt()];
        let srgb = shade(normal, base, metallic, roughness).map(|linear| (linear_to_srgb(aces(linear * SPHERE_EXPOSURE)) * 255.0) as u8);
        Color32::from_rgb(srgb[0], srgb[1], srgb[2])
    };

    // A center vertex, then each ring's vertices outwards
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color(0.0, 0.0));
    for ring in 1..=SPHERE_RINGS {
        let ring_radius = ring as f32 / SPHERE_RINGS as f32;
        for segment in 0..SPHERE_SEGMENTS {
            let angle = segment as f32 / SPHERE_SEGMENTS as f32 * std::f32::consts::TAU;
            let (dx, dy) = (angle.cos() * ring_radius, angle.sin() * ring_radius);
            mesh.colored_vertex(Pos2::new(center.x + dx * radius, center.y - dy * radius), color(dx, dy));
        }
    }

    // A fan from the center to the first ring, then quads between neighbouring rings
    for segment in 0..SPHERE_SEGMENTS {
        let (first, next) = (1 + segment, 1 + (segment + 1) % SPHERE_SEGMENTS);
        mesh.add_triangle(0, first as u32, next as u32);
    }
    for ring in 1..SPHERE_RINGS {
        let inner_start = 1 + (ring - 1) * SPHERE_SEGMENTS;
        let outer_start = 1 + ring * SPHERE_SEGMENTS;
        for segment in 0..SPHERE_SEGMENTS {
            let next_segment = (segment + 1) % SPHERE_SEGMENTS;
            let (inner, inner_next) = (inner_start + segment, inner_start + next_segment);
            let (outer, outer_next) = (outer_start + segment, outer_start + next_segment);
            mesh.add_triangle(inner as u32, outer as u32, outer_next as u32);
            mesh.add_triangle(inner as u32, outer_next as u32, inner_next as u32);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Brush alpha preview drawn as small cells (cheap, no texture).
pub fn paint_alpha(p: &Painter, rect: Rect, a: BrushAlpha, hardness: f32) {
    let n = 20;
    let cell = rect.width() / n as f32;
    for y in 0..n {
        for x in 0..n {
            let lx = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let ly = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let v = a.sample(lx, ly, hardness, 7);
            if v > 0.02 {
                let r = Rect::from_min_size(rect.min + egui::vec2(x as f32 * cell, y as f32 * cell), egui::vec2(cell + 0.5, cell + 0.5));
                p.rect_filled(r, 0.0, Color32::from_white_alpha((v * 255.0) as u8));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicUsize;

    use texturecraft_engine::core::{Generator, GeneratorKind};
    use texturecraft_engine::geom::primitives;

    use super::*;

    static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);

    fn request() -> ThumbRequest {
        ThumbRequest::for_cell(32.0, 1.0)
    }

    fn image(value: f32) -> Arc<ImageRes> {
        Arc::new(ImageRes::new(2, 2, vec![[value; 4]; 4], false))
    }

    fn project(name: &str) -> Session {
        Session::new_project(name, primitives::plane(2.0, 2), "builtin:plane", None, 128).unwrap()
    }

    /// What a render makes, running a job on this thread
    fn finish(render: ThumbRender) -> Result<LoadedPicture, LoadFailure> {
        match render {
            ThumbRender::Ready(image) => Ok(LoadedPicture::Image(image)),
            ThumbRender::Later(job) => job(&Cancel::new()),
            ThumbRender::Blank => Ok(LoadedPicture::Blank),
            _ => panic!("a render the app does not make"),
        }
    }

    fn pixels(render: ThumbRender) -> Vec<Color32> {
        match finish(render) {
            Ok(LoadedPicture::Image(image)) => image.pixels,
            _ => panic!("a picture"),
        }
    }

    /// The stores with a user who never works
    fn thumbs() -> Thumbs {
        Thumbs::new(&Context::default(), Arc::default())
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn opening_filters_returns_while_the_first_preview_is_pending() {
        let activity = Arc::new(UserActivity::default());
        activity.set_active(true);
        let thumbs = Thumbs::new(&Context::default(), Arc::clone(&activity));
        let key = AppThumbKey::shelf(ShelfPreview::Filter("blur"));
        let ctx = thumbs.ctx.clone();
        let mut shown = Vec::new();

        for _ in 0..2 {
            // No renderer takes the frame's uploads
            ctx.run_ui(egui::RawInput::default(), |ui| shown.push(thumbs.texture(ui.ctx(), &key, 32.0, Priority::VISIBLE))).textures_delta.clear();
        }
        activity.set_active(false);

        assert!(shown.iter().all(Option::is_none), "asking twice neither blocks nor shows a picture before it is made: {shown:?}");
    }

    /// An unknown filter has no picture and settles as blank; a filter that fails settles the same way (`on_devices`).
    /// A ready small picture still wins over a failed big one because the tile and the hover tip are keys of their own.
    #[test]
    fn failed_filter_previews_stop_showing_as_pending() {
        let thumbs = thumbs();

        let made = finish(thumbs.source.render(&AppThumbKey::shelf(ShelfPreview::Filter("no such filter")), &request()));

        assert!(matches!(made, Ok(LoadedPicture::Blank)), "a filter without a picture settles as blank");
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod on_devices {
        use std::sync::PoisonError;
        use std::sync::mpsc;
        use std::time::Duration;

        use texturecraft_engine::compose::{DisplayKind, ThumbImage, ThumbOutput};
        use texturecraft_engine::composite_device::{CompositeDevice, CompositeJob, DisplayMaps};
        use texturecraft_engine::gpu_failure::GpuFailure;

        use super::*;

        // The errors a preview device tells are process-wide: the tests that install one run one at a time
        use crate::preview_device::TEST_DEVICE_LOCK as DEVICE;

        /// A device that fails every composite
        struct FailingDevice;

        impl CompositeDevice for FailingDevice {
            fn display_maps(&self, _: &CompositeJob, _: &[DisplayKind]) -> Result<DisplayMaps, GpuFailure> {
                Err(GpuFailure::Device("failing preview device".into()))
            }

            fn thumbnail(&self, _: &CompositeJob, _: ThumbOutput) -> Result<ThumbImage, GpuFailure> {
                Err(GpuFailure::Refused("failing preview device".into()))
            }
        }

        /// Pauses a submitted preview at the same idle wait as the viewport's preview device
        struct PausedPreviewDevice {
            activity: Arc<UserActivity>,
            entered: mpsc::Sender<()>,
            finished: mpsc::Sender<bool>,
        }

        impl CompositeDevice for PausedPreviewDevice {
            fn display_maps(&self, job: &CompositeJob, _: &[DisplayKind]) -> Result<DisplayMaps, GpuFailure> {
                self.activity.set_active(true);
                self.entered.send(()).map_err(|error| GpuFailure::Device(error.to_string()))?;
                let cancelled = !self.activity.wait_until_idle(job.cancel);
                self.finished.send(cancelled).map_err(|error| GpuFailure::Device(error.to_string()))?;
                Err(GpuFailure::Device("paused preview finished".into()))
            }

            fn thumbnail(&self, _: &CompositeJob, _: ThumbOutput) -> Result<ThumbImage, GpuFailure> {
                Err(GpuFailure::Refused("shelf filters and materials require display maps".into()))
            }
        }

        #[test]
        fn a_filter_that_fails_on_the_gpu_settles_as_an_empty_picture() {
            let _only = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
            let device: Arc<dyn CompositeDevice> = Arc::new(FailingDevice);
            let thumbs = thumbs();
            thumbs.preview_device().set(Some(Arc::clone(&device)), &crate::notices::Notices::new());

            let made = finish(thumbs.source.render(&AppThumbKey::shelf(ShelfPreview::Filter("blur")), &request()));

            assert!(matches!(made, Ok(LoadedPicture::Blank)), "a failed filter is an empty picture, not a pending or failed one");
        }

        #[test]
        fn closing_a_shelf_cancels_its_in_flight_filter_and_orb_jobs() {
            let _only = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
            let mut outcomes = Vec::new();
            for preview in [ShelfPreview::Filter("blur"), ShelfPreview::SmartMaterial("steel_painted_worn")] {
                let activity = Arc::new(UserActivity::default());
                let (entered, started) = mpsc::channel();
                let (finished, completion) = mpsc::channel();
                let device: Arc<dyn CompositeDevice> = Arc::new(PausedPreviewDevice { activity: Arc::clone(&activity), entered, finished });
                let thumbs = Thumbs::new(&Context::default(), Arc::clone(&activity));

                // The handle holds the device weakly: `device` keeps it for the iteration
                thumbs.preview_device().set(Some(Arc::clone(&device)), &crate::notices::Notices::new());
                let ThumbRender::Later(job) = thumbs.source.render(&AppThumbKey::shelf(preview), &request()) else { panic!("a job") };
                let cancel = Cancel::new();
                let running = cancel.clone();
                let (done, ended) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = job(&running);
                    let _ = done.send(());
                });

                // Allow extra startup time under instrumentation while keeping the cancellation deadline short
                started.recv_timeout(Duration::from_secs(180)).expect("the device received its shelf preview");
                cancel.cancel();
                let cancelled = completion.recv_timeout(Duration::from_secs(3));
                activity.set_active(false);
                outcomes.push((cancelled, ended.recv_timeout(Duration::from_secs(3)).is_ok()));
            }

            assert!(outcomes.iter().all(|(cancelled, ended)| *cancelled == Ok(true) && *ended), "a cancelled render keeps running: {outcomes:?}");
        }
    }

    /// The brush sheet shows its Orientation stamp and its jitter strip from one place: each must keep a picture of its
    /// own, or the two replace each other every frame and the stamp flickers (#1335)
    #[test]
    fn brush_pictures_of_one_place_keep_pictures_of_their_own() {
        let brush = BrushSettings::default();
        let tint = [u8::MAX; 3];
        let place = "one sheet";
        let keys = [
            AppThumbKey::brush(BrushPicture::stroke(&brush, None, crate::brush_pictures::StrokeTint::Flat(tint)), place),
            AppThumbKey::brush(BrushPicture::stamp(&brush, None, tint), place),
            AppThumbKey::brush(BrushPicture::jitter(&brush, None, tint), place),
            AppThumbKey::brush(BrushPicture::alpha(&brush, None, tint), place),
        ];

        for (at, key) in keys.iter().enumerate() {
            assert!(keys.iter().skip(at + 1).all(|other| other != key), "two brush pictures of one place share a picture: {:?}", key.id);
        }
        assert!(AppThumbKey::brush(BrushPicture::stamp(&brush, None, tint), place) == keys[1], "a stamp stays the same picture as its inputs repeat");

        let warm_requests = |keys: &[AppThumbKey]| {
            let thumbs = thumbs();
            let mut textures = Vec::new();
            let mut uploads = Vec::new();

            for _ in 0..4 {
                let mut output = thumbs.ctx.run_ui(egui::RawInput::default(), |ui| {
                    textures = keys.iter().map(|key| thumbs.texture(ui.ctx(), key, 288.0, Priority::VISIBLE)).collect();
                });
                uploads.push(output.textures_delta.set.iter().filter(|(id, _)| **id != TextureId::Managed(0)).count());
                output.textures_delta.clear();
            }

            (textures, uploads)
        };
        let (textures, uploads) = warm_requests(&keys[1..3]);

        assert!(textures.iter().all(Option::is_some), "both visible previews settle");
        assert_ne!(textures[0], textures[1], "the stamp and strip keep distinct textures");
        assert!(uploads[1..].iter().all(|count| *count == 0), "unchanged previews reuse their textures: {uploads:?}");
        eprintln!("stamp and jitter uploads across four frames: {uploads:?}");
    }

    #[test]
    fn editing_an_image_invalidates_its_finished_generator_picture() {
        let thumbs = thumbs();
        let key = |image: &Arc<ImageRes>| {
            AppThumbKey::generator_preview(
                1,
                ShelfPreview::GeneratorSet {
                    generator: Box::new(Generator::new(GeneratorKind::GrayscaleConversion)),
                    images: vec![("input".into(), image.clone())],
                },
            )
        };
        let mut image = image(0.0);
        let shown = Arc::clone(&image);
        let before = thumbs.source.revision(&key(&image), &request());

        Arc::make_mut(&mut image).rgba[0] = [1.0; 4];

        assert_ne!(thumbs.source.revision(&key(&image), &request()).get(), before.get(), "the previous pixels cannot serve the edited image");
        drop(shown);
    }

    #[test]
    fn replacement_projects_release_the_previous_generators_and_discard_their_worker_results() {
        let thumbs = thumbs();
        let dirt = Generator::new(GeneratorKind::Dirt);
        let revisions = |session: &Session| {
            let image = Arc::clone(&session.images["plate.png"]);
            let generator = AppThumbKey::generator_preview(1, ShelfPreview::generator_set(&dirt, &session.images));
            let image = AppThumbKey::shelf(ShelfPreview::Image("plate.png".into(), image));
            (thumbs.source.revision(&generator, &request()).get(), thumbs.source.revision(&image, &request()).get())
        };

        let mut first = project("First");
        let first_image = image(0.5);
        first.images.insert("plate.png".into(), Arc::clone(&first_image));
        thumbs.sync(&first);
        let before = revisions(&first);
        let guard = thumbs.source.revision_guard(&AppThumbKey::shelf(ShelfPreview::Image("plate.png".into(), Arc::clone(&first_image))), &request());
        let released = Arc::downgrade(&first_image);
        let revision = first.revision;
        drop((first, first_image));

        let mut second = project("Second");
        second.revision = revision;
        second.images.insert("plate.png".into(), image(0.5));
        thumbs.sync(&second);
        let after = revisions(&second);

        assert_ne!(after.0, before.0, "the generator of another project at an equal revision is another picture");
        assert_ne!(after.1, before.1, "so is the image of the same name");
        assert!(guard.is_some(), "the image picture leases its identity");
        assert!(released.upgrade().is_none(), "the lease and the snapshot do not keep the replaced project's image");
    }

    #[test]
    fn saved_brush_refresh_discards_old_worker_result() {
        let thumbs = thumbs();
        let path =
            std::env::temp_dir().join(format!("texturecraft-brush-refresh-{}-{}.tcbrush", std::process::id(), NEXT_FILE.fetch_add(1, Ordering::Relaxed)));
        let write = |opacity: f32| std::fs::write(&path, serde_json::to_vec(&BrushSettings { opacity, ..BrushSettings::default() }).unwrap()).unwrap();
        let key = AppThumbKey::shelf(ShelfPreview::SavedBrush { path: path.clone(), settings: None, image: None });
        let revision = || thumbs.source.revision(&key, &request()).get();
        write(1.0);
        let (first_revision, first) = (revision(), pixels(thumbs.source.render(&key, &request())));

        write(0.3);
        assert_eq!(revision(), first_revision, "the file is read once until a refresh");
        assert_eq!(pixels(thumbs.source.render(&key, &request())), first, "a picture renders from the settings read");

        thumbs.refresh_saved_files();
        assert_ne!(revision(), first_revision, "a refresh moves the revision, so an older job's picture is not the current one");
        assert_ne!(pixels(thumbs.source.render(&key, &request())), first, "the refreshed picture shows the file as it is now");

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn replacing_an_image_rebuilds_its_preview() {
        let thumbs = thumbs();
        let revision =
            |image: &Arc<ImageRes>| thumbs.source.revision(&AppThumbKey::shelf(ShelfPreview::Image("sample.png".into(), Arc::clone(image))), &request()).get();

        // The store's lease keeps the replaced image's address from being reused; the test holds both images instead
        let (first, replacement) = (image(0.2), image(0.8));
        assert_ne!(revision(&first), revision(&replacement), "a replaced resource must update its preview");
    }

    /// A 2 × 2 ID map of one red, in a map of its own
    fn id_map() -> BakedMaps {
        BakedMaps { resolution: 2, maps: BTreeMap::from([(BakedMap::Id, Arc::new([1.0, 0.0, 0.0].repeat(4)))]) }
    }

    #[test]
    fn an_id_map_preview_is_kept_while_its_map_lives_and_a_rebaked_map_gets_a_new_one() {
        let thumbs = thumbs();
        let revision = |baked: &BakedMaps| thumbs.source.revision(&AppThumbKey::id_map(0, baked).expect("an ID map"), &request()).get();
        let baked = id_map();

        assert_eq!(revision(&baked), revision(&baked.clone()), "the same map keeps its preview");
        assert_ne!(revision(&baked), revision(&id_map()), "a new map of the same texture set, even of equal texels, gets a new preview");
    }

    #[test]
    fn a_generator_as_set_renders_its_settings() {
        let thumbs = thumbs();
        let render = |generator: Generator| {
            let key = AppThumbKey::generator_preview(1, ShelfPreview::GeneratorSet { generator: Box::new(generator), images: Vec::new() });
            pixels(thumbs.source.render(&key, &request()))
        };

        let plain = render(Generator::new(GeneratorKind::Dirt));
        let inverted = render(Generator { invert: true, ..Generator::new(GeneratorKind::Dirt) });

        assert_ne!(plain, inverted, "the picture follows the generator's settings");
    }
}
