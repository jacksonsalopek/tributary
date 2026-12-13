//! Resolve application artwork from desktop entries, then render it at the window's scale.
use crate::{
    controls::{glyph, icons},
    theme::palette,
};
use gio::prelude::*;
use gpui::{
    App, Asset, Global, IntoElement, RenderImage, RenderOnce, Window, div, img, prelude::*, px, rgb,
};
use image::{GenericImageView, RgbaImage, imageops};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use tributary_sdk::{Endpoint, model::SourceKind};

const ICON_SIZE: f32 = 20.;

#[derive(Clone, Hash)]
pub struct Identity {
    pub desktop_id: Option<String>,
    rule: String,
    name: String,
    advertised_icon: Option<String>,
}

impl Identity {
    pub fn source(kind: &SourceKind, name: &str) -> Option<Self> {
        let SourceKind::Application { value, .. } = kind else {
            return None;
        };
        Some(Self {
            desktop_id: None,
            rule: value.clone(),
            name: name.to_owned(),
            advertised_icon: None,
        })
    }

    pub fn with_endpoint(&mut self, endpoint: &Endpoint) {
        self.desktop_id = endpoint.application_id.clone();
        self.advertised_icon = endpoint.icon_name.clone();
        self.name.clone_from(&endpoint.name);
    }

    pub fn icon(&self, enabled: bool) -> ApplicationIcon {
        ApplicationIcon {
            identity: self.clone(),
            enabled,
        }
    }
}

#[derive(IntoElement)]
pub struct ApplicationIcon {
    identity: Identity,
    enabled: bool,
}

impl RenderOnce for ApplicationIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pixels = (ICON_SIZE * window.scale_factor()).round().clamp(1., 256.) as u16;
        let revision = cx.global::<DesktopCatalog>().revision;
        let artwork = window
            .use_asset::<IconAsset>(&(self.identity, pixels, revision), cx)
            .flatten();
        div()
            .size(px(ICON_SIZE))
            .flex_shrink_0()
            .child(match artwork {
                Some(image) => img(image)
                    .size_full()
                    .when(!self.enabled, |i| i.opacity(0.5))
                    .into_any_element(),
                None => glyph(icons::APP)
                    .size_full()
                    .text_color(rgb(if self.enabled {
                        palette().accent
                    } else {
                        palette().muted
                    }))
                    .into_any_element(),
            })
    }
}

#[derive(Default)]
struct DesktopCatalog {
    catalog: Arc<OnceLock<Catalog>>,
    revision: u64,
}
impl Global for DesktopCatalog {}

pub fn start(cx: &mut App) {
    cx.set_global(DesktopCatalog::default());
    let monitor = gio::AppInfoMonitor::get();
    let (signal, changed) = async_channel::bounded(1);
    monitor.connect_changed(move |_| {
        let _ = signal.try_send(());
    });
    cx.spawn(async move |cx| {
        let _monitor = monitor;
        while changed.recv().await.is_ok() {
            cx.update(|cx| {
                let catalog = cx.global_mut::<DesktopCatalog>();
                catalog.catalog = Arc::default();
                catalog.revision += 1;
                cx.refresh_windows();
            })
            .ok();
        }
    })
    .detach();
}

#[derive(Clone)]
enum Icon {
    File(PathBuf),
    Themed(Vec<String>),
}

impl Icon {
    fn from_app(app: &gio::AppInfo) -> Option<Self> {
        let icon = app.icon()?;
        if let Some(file) = icon.downcast_ref::<gio::FileIcon>() {
            return file
                .file()
                .path()
                .filter(|p| p.is_absolute())
                .map(Self::File);
        }
        let names = icon
            .downcast_ref::<gio::ThemedIcon>()?
            .names()
            .into_iter()
            .map(|name| name.to_string())
            .collect();
        Some(Self::Themed(names))
    }
}

struct Catalog {
    apps: HashMap<String, Icon>,
    theme: String,
}

/// A D-Bus-activatable desktop entry can omit Exec. GIO's AppInfo::executable
/// assumes a non-null native result, so read the optional key before parsing.
pub fn desktop_binary(app: &gio::DesktopAppInfo) -> Option<String> {
    let exec = app.string("Exec")?;
    let args = gio::glib::shell_parse_argv(exec.as_str()).ok()?;
    Path::new(args.first()?)
        .file_name()?
        .to_str()
        .filter(|s| !matches!(*s, "env" | "sh" | "bash" | "flatpak" | "electron"))
        .map(str::to_owned)
}

impl Catalog {
    fn load() -> Self {
        let mut apps = HashMap::new();
        let mut entries = gio::AppInfo::all();
        // Prefer visible desktop entries when an incidental helper shares its name or executable.
        entries.sort_by_key(|app| (!app.should_show(), app.id()));
        for app in entries {
            let Some(icon) = Icon::from_app(&app) else {
                continue;
            };
            let Some(desktop) = app.downcast_ref::<gio::DesktopAppInfo>() else {
                continue;
            };
            let aliases = [
                app.id()
                    .map(|id| id.trim_end_matches(".desktop").to_owned()),
                desktop.string("X-Flatpak").map(Into::into),
                desktop.startup_wm_class().map(Into::into),
                desktop.locale_string("Name").map(Into::into),
                desktop.locale_string("X-GNOME-FullName").map(Into::into),
                desktop_binary(desktop),
            ];
            for key in aliases.into_iter().flatten().filter(|s| !s.is_empty()) {
                apps.entry(key.to_lowercase())
                    .or_insert_with(|| icon.clone());
            }
        }
        let theme = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
            .filter(|schema| schema.has_key("icon-theme"))
            .map(|schema| {
                gio::Settings::new_full(&schema, gio::SettingsBackend::NONE, None)
                    .string("icon-theme")
                    .to_string()
            })
            .unwrap_or_else(|| "hicolor".into());
        Self { apps, theme }
    }

    fn load_icon(&self, app: &Identity, pixels: u16) -> Option<RenderImage> {
        let find_entry = |key: &str| {
            self.apps
                .get(&key.trim_end_matches(".desktop").to_lowercase())
        };
        let themed = |name: &str| {
            // PipeWire clients may suggest a theme name; only installed desktop entries can supply file paths.
            if !valid_theme_name(name) {
                return None;
            }
            freedesktop_icons::lookup(name)
                .with_size(pixels.next_power_of_two())
                .with_theme(&self.theme)
                .find()
                .filter(|p| p.is_absolute())
                .and_then(|path| read_art(&path, pixels))
        };
        let load = |icon: &Icon| match icon {
            Icon::File(path) => read_art(path, pixels),
            Icon::Themed(names) => names.iter().find_map(|n| themed(n)),
        };
        app.desktop_id
            .as_deref()
            .and_then(find_entry)
            .and_then(load)
            .or_else(|| app.advertised_icon.as_deref().and_then(themed))
            .or_else(|| find_entry(&app.rule).and_then(load))
            .or_else(|| find_entry(&app.name).and_then(load))
            .or_else(|| {
                [
                    app.desktop_id.as_deref(),
                    Some(app.rule.as_str()),
                    Some(app.name.as_str()),
                ]
                .into_iter()
                .flatten()
                .find_map(|id| themed(id).or_else(|| themed(&id.to_lowercase())))
            })
    }
}

fn valid_theme_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.chars().any(char::is_control)
}

struct IconAsset;
impl Asset for IconAsset {
    type Source = (Identity, u16, u64);
    type Output = Option<Arc<RenderImage>>;

    fn load(
        (identity, pixels, _revision): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let catalog = cx.global::<DesktopCatalog>().catalog.clone();
        async move {
            catalog
                .get_or_init(Catalog::load)
                .load_icon(&identity, pixels)
                .map(Arc::new)
        }
    }
}

fn read_art(path: &Path, pixels: u16) -> Option<RenderImage> {
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let image = match path.extension().and_then(OsStr::to_str) {
        Some("svg" | "svgz") => {
            use resvg::{
                tiny_skia::{Pixmap, Transform},
                usvg,
            };
            let mut options = usvg::Options::default();
            options.image_href_resolver.resolve_string = Box::new(|_, _| None);
            let tree = usvg::Tree::from_data(&bytes, &options).ok()?;
            let size = tree.size();
            let scale = f32::from(pixels) * 3. / size.width().max(size.height());
            let mut raster = Pixmap::new(
                (size.width() * scale).ceil() as u32,
                (size.height() * scale).ceil() as u32,
            )?;
            resvg::render(
                &tree,
                Transform::from_scale(scale, scale),
                &mut raster.as_mut(),
            );
            RgbaImage::from_raw(raster.width(), raster.height(), raster.take())?
        }
        _ => {
            let reader = || {
                image::ImageReader::new(std::io::Cursor::new(&bytes))
                    .with_guessed_format()
                    .ok()
            };
            let (w, h) = reader()?.into_dimensions().ok()?;
            if w.max(h) > 4096 {
                return None;
            }
            let mut rgba = reader()?.decode().ok()?.into_rgba8();
            for p in rgba.pixels_mut() {
                let alpha = u16::from(p[3]);
                for c in &mut p.0[..3] {
                    *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
                }
            }
            rgba
        }
    };
    let image = frame(image, u32::from(pixels))?;
    Some(RenderImage::new([image::Frame::new(image)]))
}

// Work entirely in premultiplied RGBA while resampling. GPUI's texture atlas takes straight BGRA.
fn frame(image: RgbaImage, size: u32) -> Option<RgbaImage> {
    let (mut x0, mut y0) = image.dimensions();
    let (mut x1, mut y1) = (0, 0);
    for (x, y, _) in image.enumerate_pixels().filter(|(_, _, p)| p[3] != 0) {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + 1);
        y1 = y1.max(y + 1);
    }
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let bounds = imageops::crop_imm(&image, x0, y0, x1 - x0, y1 - y0);
    let side = size.saturating_sub(2).max(1);
    let scale = side as f32 / bounds.width().max(bounds.height()) as f32;
    let (w, h) = (
        (bounds.width() as f32 * scale).round().max(1.) as u32,
        (bounds.height() as f32 * scale).round().max(1.) as u32,
    );
    let resized = imageops::resize(&*bounds, w, h, imageops::FilterType::Lanczos3);
    let mut output = RgbaImage::new(size, size);
    for (x, y, p) in resized.enumerate_pixels().filter(|(_, _, p)| p[3] > 0) {
        let alpha = u32::from(p[3]);
        let straight = |c: u8| ((u32::from(c) * 255 + alpha / 2) / alpha).min(255) as u8;
        output.put_pixel(
            (size - w) / 2 + x,
            (size - h) / 2 + y,
            image::Rgba([straight(p[2]), straight(p[1]), straight(p[0]), p[3]]),
        );
    }
    Some(output)
}
