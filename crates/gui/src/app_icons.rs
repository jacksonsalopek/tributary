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
    desktop_id: Option<String>,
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

    pub fn playback(name: &str, endpoint: Option<&Endpoint>) -> Self {
        Self {
            name: name.to_owned(),
            rule: endpoint
                .and_then(|e| e.value.clone())
                .unwrap_or_else(|| name.to_owned()),
            desktop_id: endpoint.and_then(|e| e.application_id.clone()),
            advertised_icon: endpoint.and_then(|e| e.icon_name.clone()),
        }
    }

    pub fn with_endpoint(&mut self, endpoint: &Endpoint) {
        self.set_hints(endpoint.application_id.clone(), endpoint.icon_name.clone());
        self.name.clone_from(&endpoint.name);
    }

    pub fn set_hints(&mut self, desktop_id: Option<String>, icon_name: Option<String>) {
        self.desktop_id = desktop_id;
        self.advertised_icon = icon_name;
    }

    pub fn icon(&self, enabled: bool) -> ApplicationIcon {
        ApplicationIcon {
            identity: self.clone(),
            enabled,
            initial: None,
        }
    }

    // The mixer has no adjacent name to distinguish apps without artwork.
    pub fn mixer_icon(self, enabled: bool) -> ApplicationIcon {
        ApplicationIcon {
            initial: self.name.chars().find(|c| c.is_alphanumeric()),
            identity: self,
            enabled,
        }
    }
}

#[derive(IntoElement)]
pub struct ApplicationIcon {
    identity: Identity,
    enabled: bool,
    initial: Option<char>,
}

impl RenderOnce for ApplicationIcon {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pixels = (ICON_SIZE * window.scale_factor()).round().clamp(1., 256.) as u16;
        if let Some(games) = cx.try_global::<crate::steam::Games>()
            && let Some(game) = games
                .find(&self.identity.rule)
                .or_else(|| games.find(&self.identity.name))
        {
            self.identity.advertised_icon = Some(game.icon.clone());
        }
        let revision = cx.global::<DesktopCatalog>().revision;
        let artwork = window
            .use_asset::<IconAsset>(&(self.identity, pixels, revision), cx)
            .flatten();
        div()
            .size(px(ICON_SIZE))
            .flex_shrink_0()
            .child(match (artwork, self.initial) {
                (Some((image, tone)), initial) => div()
                    .size_full()
                    .when(
                        initial.is_some() && crate::theme::contrast(tone, palette().panel) < 2.,
                        |d| d.rounded_sm().bg(rgb(palette().muted)),
                    )
                    .child(img(image).size_full().grayscale(!self.enabled))
                    .into_any_element(),
                (None, Some(initial)) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(rgb(if self.enabled {
                        palette().selected
                    } else {
                        palette().control
                    }))
                    .text_color(rgb(if self.enabled {
                        palette().accent_text
                    } else {
                        palette().muted
                    }))
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(initial.to_ascii_uppercase().to_string())
                    .into_any_element(),
                (None, None) => glyph(icons::APP)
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
    let _ = signal.try_send(());
    monitor.connect_changed(move |_| {
        let _ = signal.try_send(());
    });
    cx.spawn(async move |cx| {
        let _monitor = monitor;
        while changed.recv().await.is_ok() {
            let games = cx
                .background_executor()
                .spawn(async { crate::steam::Games::load() })
                .await;
            cx.update(|cx| {
                cx.set_global(games);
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
    exported: Vec<(Option<u16>, PathBuf)>,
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
        // Hicolor overlays (including Flatpak's host mounts) can lack their own index.theme.
        let roots = [gio::glib::user_data_dir()]
            .into_iter()
            .chain(gio::glib::system_data_dirs())
            .chain([
                "/run/host/user-share".into(),
                "/run/host/share".into(),
                crate::steam::flatpak_data(),
            ]);
        let exported = exported_icon_dirs(roots, &theme);
        Self {
            apps,
            theme,
            exported,
        }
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
                .or_else(|| self.load_exported(name, pixels))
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

    fn load_exported(&self, name: &str, pixels: u16) -> Option<RenderImage> {
        let mut dirs = self.exported.iter().collect::<Vec<_>>();
        dirs.sort_by_key(|(size, _)| {
            // At equal coverage prefer scalable artwork and downsampling.
            let size = size.unwrap_or(pixels);
            (size < pixels, size.abs_diff(pixels))
        });
        dirs.into_iter().find_map(|(_, dir)| {
            ["svg", "png"].into_iter().find_map(|ext| {
                let path = dir.join(format!("{name}.{ext}"));
                read_art(&path, pixels)
            })
        })
    }
}

fn exported_icon_dirs(
    roots: impl IntoIterator<Item = PathBuf>,
    theme: &str,
) -> Vec<(Option<u16>, PathBuf)> {
    let mut dirs = Vec::new();
    for root in roots {
        let themes = Some(theme)
            .filter(|t| *t != "hicolor" && valid_theme_name(t))
            .into_iter()
            .chain(["hicolor"]);
        for theme in themes {
            let Ok(entries) = std::fs::read_dir(root.join("icons").join(theme)) else {
                continue;
            };
            for entry in entries.flatten() {
                let dirname = entry.file_name();
                let name = dirname.to_string_lossy();
                let pixels = if name == "scalable" {
                    None
                } else if let Some(size) = directory_pixel_size(&name) {
                    Some(size)
                } else {
                    continue;
                };
                let dir = entry.path().join("apps");
                if dir.is_dir() {
                    dirs.push((pixels, dir));
                }
            }
        }
    }
    dirs
}

fn directory_pixel_size(name: &str) -> Option<u16> {
    let (size, scale) = name.split_once('@').unwrap_or((name, "1"));
    let (width, height) = size.split_once('x')?;
    let width = width.parse::<u16>().ok()?;
    if width != height.parse::<u16>().ok()? {
        return None;
    }
    width.checked_mul(scale.parse().ok()?).filter(|&p| p > 0)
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
    type Output = Option<(Arc<RenderImage>, u32)>;

    fn load(
        (identity, pixels, _revision): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let catalog = cx.global::<DesktopCatalog>().catalog.clone();
        async move {
            catalog
                .get_or_init(Catalog::load)
                .load_icon(&identity, pixels)
                .map(|image| {
                    let tone = icon_tone(&image);
                    (Arc::new(image), tone)
                })
        }
    }
}

// Compute the icon's grayscale tone once during loading. Ignore transparent
// padding so a dark symbol can get a light backing on an OLED strip.
fn icon_tone(image: &RenderImage) -> u32 {
    let mut total = 0u64;
    let mut weight = 0u64;
    for bgra in image.as_bytes(0).unwrap_or_default().chunks_exact(4) {
        let alpha = u64::from(bgra[3]);
        total +=
            alpha * (21 * u64::from(bgra[2]) + 72 * u64::from(bgra[1]) + 7 * u64::from(bgra[0]));
        weight += alpha;
    }
    (total / (100 * weight.max(1))) as u32 * 0x010101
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
    // AppImage desktop entries can point at extensionless PNGs. Let the
    // raster decoder identify those from their signature.
    let ext = path
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    decode_art(&bytes, &ext, pixels)
}

fn decode_art(bytes: &[u8], extension: &str, pixels: u16) -> Option<RenderImage> {
    let image = match extension {
        "svg" | "svgz" => {
            use resvg::{
                tiny_skia::{Pixmap, Transform},
                usvg,
            };
            let mut options = usvg::Options::default();
            options.image_href_resolver.resolve_string = Box::new(|_, _| None);
            let tree = usvg::Tree::from_data(bytes, &options).ok()?;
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
                image::ImageReader::new(std::io::Cursor::new(bytes))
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
    let margin = (size as f32 / ICON_SIZE).round() as u32;
    let side = size.saturating_sub(2 * margin).max(1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use gio::glib::{KeyFile, KeyFileFlags};
    use std::io::Cursor;

    const RED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><rect x="16" y="16" width="64" height="32" fill="#ff0000" fill-opacity=".5"/></svg>"##;

    fn assert_red_frame(image: &RenderImage, scale: u32) {
        assert_eq!(icon_tone(image), 0x353535);
        let size = 20 * scale;
        let bytes = image.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), (size * size * 4) as usize);
        let mut coords = Vec::new();
        for (i, bgra) in bytes.chunks_exact(4).enumerate() {
            if bgra[3] > 0 {
                // Straight BGRA after filtering retains red even at translucent edges.
                assert_eq!(&bgra[..3], &[0, 0, 255]);
                coords.push((i as u32 % size, i as u32 / size));
            } else {
                assert_eq!(bgra, [0, 0, 0, 0]);
            }
        }
        let width = 18 * scale;
        let height = 9 * scale;
        assert_eq!(coords.iter().map(|p| p.0).min(), Some(scale));
        assert_eq!(coords.iter().map(|p| p.0).max(), Some(size - scale - 1));
        assert_eq!(coords.iter().map(|p| p.1).min(), Some((size - height) / 2));
        assert_eq!(coords.len() as u32, width * height);
        let center_alpha = bytes[((size / 2 * size + size / 2) * 4 + 3) as usize];
        assert!(center_alpha.abs_diff(128) <= 1);
    }

    #[test]
    fn svg_and_raster_icons_fit_the_same_physical_frame_and_preserve_alpha() {
        // Invisible blue around a red image must never leak into the resampled artwork.
        let png = RgbaImage::from_fn(96, 64, |x, y| {
            if (16..80).contains(&x) && (16..48).contains(&y) {
                image::Rgba([255, 0, 0, 128])
            } else {
                image::Rgba([0, 0, 255, 0])
            }
        });
        let mut buffer = Cursor::new(Vec::new());
        png.write_to(&mut buffer, image::ImageFormat::Png).unwrap();
        for scale in [1, 2] {
            let pixels = (20 * scale) as u16;
            assert_red_frame(&decode_art(RED_SVG, "svg", pixels).unwrap(), scale);
            assert_red_frame(&decode_art(buffer.get_ref(), "png", pixels).unwrap(), scale);
        }
    }

    #[test]
    fn desktop_file_icon_can_be_an_extensionless_png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("discord");
        RgbaImage::from_pixel(32, 32, image::Rgba([88, 101, 242, 255]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let entry = KeyFile::new();
        entry
            .load_from_data(
                &format!(
                    "[Desktop Entry]\nType=Application\nName=Discord\nDBusActivatable=true\nIcon={}\n",
                    path.display()
                ),
                KeyFileFlags::NONE,
            )
            .unwrap();
        let desktop = gio::DesktopAppInfo::from_keyfile(&entry).unwrap();
        let catalog = Catalog {
            apps: HashMap::from([(
                "discord".into(),
                Icon::from_app(desktop.upcast_ref()).unwrap(),
            )]),
            theme: "hicolor".into(),
            exported: Vec::new(),
        };
        let icon = catalog
            .load_icon(&Identity::playback("Discord", None), 20)
            .unwrap();
        let center = (10 * 20 + 10) * 4;
        assert_eq!(
            &icon.as_bytes(0).unwrap()[center..center + 4],
            &[242, 101, 88, 255]
        );
    }

    #[test]
    fn incomplete_entries_and_invalid_art_have_a_fallback() {
        let entry = KeyFile::new();
        entry.load_from_data(
            "[Desktop Entry]\nType=Application\nName=DBus App\nDBusActivatable=true\nIcon=example\n",
            KeyFileFlags::NONE,
        ).unwrap();
        let app = gio::DesktopAppInfo::from_keyfile(&entry).unwrap();
        assert_eq!(desktop_binary(&app), None);
        assert!(decode_art(b"broken", "png", 20).is_none());
        assert!(decode_art(b"<svg/>", "svg", 20).is_none());
        assert!(frame(RgbaImage::new(24, 24), 20).is_none());
        assert_eq!(directory_pixel_size("48x48@2"), Some(96));
        assert_eq!(directory_pixel_size("4096x4096@100"), None);
        for name in [
            "",
            "../image",
            "/tmp/icon.svg",
            "file:///tmp/image",
            "app\nname",
        ] {
            assert!(!valid_theme_name(name));
        }
        assert!(valid_theme_name("org.example.Audio"));
    }

    #[test]
    fn finds_flatpak_or_per_user_artwork_without_a_local_theme_index() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("icons/hicolor/scalable/apps");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("org.example.FramingTest.svg"), RED_SVG).unwrap();
        let catalog = Catalog {
            apps: HashMap::new(),
            theme: "hicolor".into(),
            exported: exported_icon_dirs([temp.path().to_owned()], "hicolor"),
        };
        let app = Identity {
            desktop_id: None,
            rule: "electron".into(),
            name: "Example".into(),
            advertised_icon: Some("org.example.FramingTest".into()),
        };
        assert_red_frame(&catalog.load_icon(&app, 20).unwrap(), 1);
    }
}
