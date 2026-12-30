mod gtk;
pub(crate) mod metrics;
mod preferences;
mod resolve;
pub use preferences::{ColorMode, Preferences, ThemeSource};
use resolve::ThemeState;

use gio::{glib, prelude::*};
use gpui::{App, Timer};
use std::{
    cell::Cell,
    collections::HashMap,
    env,
    fs::File,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    pub background: u32,
    pub panel: u32,
    pub card: u32,
    pub control: u32,
    pub hover: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub on_accent: u32,
    pub accent_hover: u32,
    pub selected: u32,
    pub jack: u32,
    pub meter_fill: u32,
    pub meter_gradient: Option<MeterGradient>,
    pub meter_warning: u32,
    pub meter_clip: u32,
    pub danger_surface: u32,
}

const OLED: Palette = Palette {
    background: 0x000000,
    panel: 0x0b0d0e,
    card: 0x151819,
    control: 0x202425,
    hover: 0x303738,
    border: 0x343a3c,
    text: 0xedf3f2,
    muted: 0xa8b4b3,
    accent: 0x77dfd3,
    accent_text: 0x77dfd3,
    on_accent: 0x10342f,
    accent_hover: 0x9deae1,
    selected: 0x193936,
    jack: 0x91b3ae,
    meter_fill: 0x77dfd3,
    meter_gradient: None,
    meter_warning: 0xe4bb7e,
    meter_clip: 0xef8877,
    danger_surface: 0x502725,
};

// GPUI renders windows, text inputs and deferred canvas/hover callbacks on its
// foreground thread. They all read the same snapshot, including between frames.
thread_local! { static CURRENT: Cell<Palette> = const { Cell::new(OLED) }; }

pub fn palette() -> Palette {
    CURRENT.get()
}

pub(crate) struct AnalyzerColors {
    pub surface: u32,
    pub grid: u32,
    pub axis: u32,
    pub pre: u32,
    pub post: u32,
    pub response: u32,
    pub cross: u32,
}

pub(crate) fn analyzer() -> AnalyzerColors {
    AnalyzerColors::new(palette(), preferences().minimal)
}

pub(crate) fn eq_analyzer(enabled: bool) -> AnalyzerColors {
    if enabled {
        analyzer()
    } else {
        AnalyzerColors::new(
            Palette {
                accent: 0x111111,
                ..palette()
            },
            true,
        )
    }
}

impl AnalyzerColors {
    fn new(palette: Palette, minimal: bool) -> Self {
        // Keep the plot dark for the colored band handles in both window modes.
        // The control accent is neutral in Minimal color, unlike the VU fill.
        let surface = mix(0x111111, palette.accent, 0.035);
        let post = if minimal {
            0xd0d0d0
        } else {
            readable(palette.accent, surface, 6.)
        };
        Self {
            surface,
            grid: mix(surface, 0xffffff, 0.10),
            axis: mix(surface, 0xffffff, 0.22),
            pre: if minimal {
                0x969696
            } else {
                mix(0x969696, post, 0.32)
            },
            post,
            response: if minimal { 0xf0f0f0 } else { 0xffce73 },
            cross: if minimal { 0xaaaaaa } else { 0xba99fa },
        }
    }
}

thread_local! { static STATE: Cell<ThemeState> = Cell::new(ThemeState::default()); }

pub fn preferences() -> Preferences {
    STATE.get().prefs
}

pub fn source_available(source: ThemeSource) -> bool {
    STATE.get().available(source)
}

fn preferences_path() -> std::path::PathBuf {
    glib::user_config_dir().join("tributary/appearance.json")
}

pub fn set_preferences(prefs: Preferences, cx: &mut App) -> Result<(), String> {
    if prefs != preferences() {
        prefs
            .save(&preferences_path())
            .map_err(|error| format!("Could not save appearance settings. {error}"))?;
        apply(
            ThemeState {
                prefs,
                ..STATE.get()
            },
            cx,
        );
    }
    Ok(())
}

fn apply(state: ThemeState, cx: &mut App) {
    CURRENT.set(state.resolve());
    STATE.set(state);
    cx.refresh_windows();
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
struct Colors {
    background: Option<u32>,
    foreground: Option<u32>,
    accent: Option<u32>,
    meter_gradient: Option<MeterGradient>,
    warning: Option<u32>,
    danger: Option<u32>,
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
struct Appearance {
    light: Option<bool>,
    accent: Option<u32>,
}

fn mix(a: u32, b: u32, fraction: f64) -> u32 {
    let channel = |shift: u32| {
        let x = f64::from((a >> shift) & 255);
        let y = f64::from((b >> shift) & 255);
        (x + (y - x) * fraction).round() as u32
    };
    channel(16) << 16 | channel(8) << 8 | channel(0)
}

fn luminance(color: u32) -> f64 {
    let channel = |shift: u32| {
        let s = f64::from((color >> shift) & 255) / 255.;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub(crate) fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn ink(surface: u32) -> u32 {
    if contrast(0xffffff, surface) > contrast(0, surface) {
        0xffffff
    } else {
        0
    }
}

fn readable(color: u32, surface: u32, ratio: f64) -> u32 {
    let end = ink(surface);
    (0..=20)
        .map(|n| mix(color, end, f64::from(n) / 20.))
        .find(|&candidate| contrast(candidate, surface) >= ratio)
        .unwrap_or(end)
}

impl Palette {
    pub(crate) fn capture(self, kind: tributary_sdk::mixer::CaptureKind) -> u32 {
        use tributary_sdk::mixer::CaptureKind::*;
        let color = match kind {
            Input => 0xff923e,
            System => 0xbb8cff,
            Virtual => self.text,
            Unknown => self.muted,
        };
        readable(color, self.card, 3.)
    }

    pub fn route_controls(self, enabled: bool) -> Self {
        if enabled {
            return self;
        }
        let accent = resolve::gray(self.muted);
        let text = resolve::gray(self.text);
        Self {
            accent,
            accent_hover: mix(accent, text, 0.5),
            accent_text: text,
            on_accent: ink(accent),
            selected: mix(resolve::gray(self.card), accent, 0.22),
            // Small labels still need enough contrast after the card is faded.
            muted: text,
            ..self
        }
    }

    fn resolve(colors: Colors, appearance: Appearance) -> Self {
        let ui_colors = Colors {
            meter_gradient: None,
            ..colors
        };
        if ui_colors == Colors::default()
            && !appearance.light.unwrap_or(false)
            && appearance.accent.is_none()
        {
            return Self {
                meter_gradient: colors.meter_gradient,
                ..OLED
            };
        }
        let background = colors
            .background
            .unwrap_or(if appearance.light.unwrap_or(false) {
                0xf6f6f5
            } else {
                OLED.background
            });
        let light = ink(background) == 0;
        let text = readable(
            colors
                .foreground
                .unwrap_or(if light { 0x202324 } else { OLED.text }),
            background,
            7.,
        );
        let surface = |amount| mix(background, text, amount);
        let card = surface(0.085);
        let control = surface(0.14);
        let hover = surface(0.20);
        let accent = readable(
            colors.accent.or(appearance.accent).unwrap_or(OLED.accent),
            control,
            3.,
        );
        let on_accent = ink(accent);
        let meter_clip = readable(colors.danger.unwrap_or(OLED.meter_clip), control, 4.5);
        Self {
            background,
            panel: surface(0.045),
            card,
            control,
            hover,
            border: surface(0.28),
            text: readable(text, hover, 4.5),
            muted: readable(surface(0.70), hover, 4.5),
            accent,
            accent_text: readable(accent, hover, 4.5),
            on_accent,
            accent_hover: mix(accent, 0xffffff ^ on_accent, 0.15),
            selected: mix(card, accent, 0.18),
            jack: readable(mix(text, accent, 0.35), control, 3.),
            meter_fill: accent,
            meter_gradient: colors.meter_gradient,
            meter_warning: readable(colors.warning.unwrap_or(OLED.meter_warning), control, 3.),
            meter_clip,
            danger_surface: mix(control, meter_clip, 0.18),
        }
    }
}

fn hex(s: &str) -> Option<u32> {
    let digits = s.strip_prefix('#')?;
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn read_config(path: &Path) -> Option<String> {
    let mut source = String::new();
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_string(&mut source)
        .ok()?;
    Some(source)
}

fn omarchy_colors(path: &Path) -> Option<Colors> {
    let table: toml::Table = toml::from_str(&read_config(path)?).ok()?;
    let color = |name: &str| table.get(name)?.as_str().and_then(hex);
    let colors = Colors {
        background: color("background"),
        foreground: color("foreground"),
        accent: color("accent").or_else(|| color("color4")),
        warning: color("yellow").or_else(|| color("color3")),
        danger: color("red").or_else(|| color("color1")),
        ..Colors::default()
    };
    (colors != Colors::default()).then_some(colors)
}

/// Hyprland's border shader accepts ten evenly spaced ARGB stops.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MeterGradient {
    colors: [u32; 10],
    len: u8,
}

impl MeterGradient {
    pub fn stops(&self) -> &[u32] {
        &self.colors[..usize::from(self.len)]
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        let mut gradient = Self {
            colors: [0; 10],
            len: 0,
        };
        let mut tokens = value.split_ascii_whitespace().peekable();
        while let Some(token) = tokens.next_if(|t| *t != "whole_monitor" && !t.ends_with("deg")) {
            // getoption formats ARGB as hex without leading zeroes.
            let hex = token
                .strip_prefix("0x")
                .or_else(|| token.strip_prefix("0X"))
                .unwrap_or(token);
            if hex.len() > 8 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            *gradient.colors.get_mut(usize::from(gradient.len))? =
                u32::from_str_radix(hex, 16).ok()?;
            gradient.len += 1;
        }
        // Validate the compositor suffix. Meter colors always run from quiet to peak.
        tokens.next_if_eq(&"whole_monitor");
        if let Some(token) = tokens.next() {
            token.strip_suffix("deg")?.parse::<i32>().ok()?;
        }
        (tokens.next().is_none() && gradient.stops().iter().any(|argb| argb >> 24 != 0))
            .then_some(gradient)
    }
}

impl Colors {
    fn apply_border(&mut self, border: MeterGradient) {
        if self.accent.is_none() {
            self.accent = border
                .stops()
                .first()
                .filter(|c| *c >> 24 != 0)
                .map(|c| c & 0xffffff);
        }
        self.meter_gradient = (border.stops().len() > 1).then_some(border);
    }
}

fn border_gradient(json: &str) -> Option<MeterGradient> {
    let option: serde_json::Value = serde_json::from_str(json).ok()?;
    if option["set"] == false {
        return None;
    }
    let gradient = option["gradient"]
        .as_str()
        .or_else(|| option["str"].as_str())?;
    MeterGradient::parse(gradient)
}

fn hyprland_border(socket: &Path) -> Option<MeterGradient> {
    let mut ipc = UnixStream::connect(socket).ok()?;
    let timeout = Some(Duration::from_millis(400));
    ipc.set_write_timeout(timeout).ok()?;
    ipc.set_read_timeout(timeout).ok()?;
    ipc.write_all(b"j/getoption general:col.active_border")
        .ok()?;
    let mut reply = String::new();
    ipc.take(8192).read_to_string(&mut reply).ok()?;
    border_gradient(&reply)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct NativeColors {
    omarchy: Option<Colors>,
    hyprland: Option<MeterGradient>,
    gtk: Option<Appearance>,
}

struct NativeSources {
    gtk_config: Option<PathBuf>,
    gnome_session: bool,
    palettes: Vec<PathBuf>,
    socket: Option<PathBuf>,
}

impl NativeSources {
    fn discover() -> Self {
        let sandboxed = super::portal::sandboxed();
        let home = env::var_os("HOME").map(PathBuf::from);
        let root = |native, host| {
            env::var_os(if sandboxed { host } else { native })
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        // Flatpak remaps XDG roots to the app's private storage. Omarchy
        // itself also supports its conventional state/config locations.
        let mut palettes = Vec::new();
        for base in [
            root("XDG_STATE_HOME", "HOST_XDG_STATE_HOME"),
            home.as_ref().map(|p| p.join(".local/state")),
            root("XDG_CONFIG_HOME", "HOST_XDG_CONFIG_HOME"),
            home.as_ref().map(|p| p.join(".config")),
        ]
        .into_iter()
        .flatten()
        {
            let file = base.join("omarchy/current/theme/colors.toml");
            if !palettes.contains(&file) {
                palettes.push(file);
            }
        }
        let socket = if !sandboxed && env::var_os("WAYLAND_DISPLAY").is_some() {
            env::var_os("HYPRLAND_INSTANCE_SIGNATURE").and_then(|sig| {
                env::var_os("XDG_RUNTIME_DIR").map(|root| {
                    PathBuf::from(root)
                        .join("hypr")
                        .join(sig)
                        .join(".socket.sock")
                })
            })
        } else {
            None
        };
        let gtk_config = (!sandboxed).then(glib::user_config_dir);
        let gnome_session = env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("gnome"))
        });
        Self {
            palettes,
            socket,
            gtk_config,
            gnome_session,
        }
    }

    fn read(&self) -> NativeColors {
        NativeColors {
            omarchy: self.palettes.iter().find_map(|p| omarchy_colors(p)),
            hyprland: self.socket.as_deref().and_then(hyprland_border),
            gtk: self
                .gtk_config
                .as_deref()
                .and_then(|path| gtk::read(path, self.gnome_session)),
        }
    }
}

enum Change {
    Native(NativeColors),
    Desktop(PortalColors),
}

const APPEARANCE: &str = "org.freedesktop.appearance";
const GTK_INTERFACE: &str = "org.gnome.desktop.interface";
const PORTAL_NAMESPACES: [&str; 2] = [APPEARANCE, GTK_INTERFACE];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PortalColors {
    appearance: Appearance,
    gtk: Option<Appearance>,
}

type PortalSettings = HashMap<String, HashMap<String, glib::Variant>>;

impl PortalColors {
    fn from_settings(values: &PortalSettings) -> Self {
        Self {
            appearance: values.get(APPEARANCE).map(appearance).unwrap_or_default(),
            gtk: values
                .get(GTK_INTERFACE)
                .map(|settings| gtk::interface_values(|name| settings.get(name).cloned()))
                .filter(|gtk| gtk != &Appearance::default()),
        }
    }
}

fn appearance(settings: &HashMap<String, glib::Variant>) -> Appearance {
    let accent = settings
        .get("accent-color")
        .and_then(|v| v.get::<(f64, f64, f64)>())
        .filter(|&(r, g, b)| [r, g, b].into_iter().all(|n| (0.0..=1.0).contains(&n)))
        .map(|(r, g, b)| {
            let byte = |n: f64| (n * 255.).round() as u32;
            byte(r) << 16 | byte(g) << 8 | byte(b)
        });
    Appearance {
        light: match settings.get("color-scheme").and_then(|v| v.get::<u32>()) {
            Some(1) => Some(false),
            Some(2) => Some(true),
            _ => None,
        },
        accent,
    }
}

async fn watch_portal(updates: async_channel::Sender<Change>) {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return;
    };
    let (changed, refresh) = async_channel::bounded(1);
    let _settings = PORTAL_NAMESPACES.map(|namespace| {
        let changed = changed.clone();
        bus.subscribe_to_signal(
            Some("org.freedesktop.portal.Desktop"),
            Some("org.freedesktop.portal.Settings"),
            Some("SettingChanged"),
            Some("/org/freedesktop/portal/desktop"),
            Some(namespace),
            gio::DBusSignalFlags::NONE,
            move |_| {
                let _ = changed.try_send(());
            },
        )
    });
    let portal = "org.freedesktop.portal.Desktop";
    let _owner = bus.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(portal),
        gio::DBusSignalFlags::NONE,
        move |_| {
            let _ = changed.try_send(());
        },
    );
    loop {
        let result = bus
            .call_future(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "ReadAll",
                Some(&(PORTAL_NAMESPACES.as_slice(),).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
            )
            .await;
        let portal = result
            .ok()
            .and_then(|v| v.get::<(PortalSettings,)>())
            .map(|(values,)| PortalColors::from_settings(&values))
            .unwrap_or_default();
        if updates.send(Change::Desktop(portal)).await.is_err() {
            break;
        }
        if refresh.recv().await.is_err() {
            break;
        }
    }
}

#[cfg(debug_assertions)]
pub(crate) fn preview(prefs: Preferences, cx: &mut App) {
    apply(
        ThemeState {
            prefs,
            ..ThemeState::default()
        },
        cx,
    );
}

pub fn start(cx: &mut App) {
    apply(
        ThemeState {
            prefs: Preferences::load(&preferences_path()),
            ..ThemeState::default()
        },
        cx,
    );
    let (updates, changes) = async_channel::unbounded();
    glib::MainContext::default().spawn_local(watch_portal(updates.clone()));
    cx.background_executor()
        .spawn(async move {
            let sources = NativeSources::discover();
            let mut previous = None;
            loop {
                let colors = sources.read();
                if previous != Some(colors) {
                    previous = Some(colors);
                    if updates.send(Change::Native(colors)).await.is_err() {
                        break;
                    }
                }
                Timer::after(Duration::from_secs(4)).await;
            }
        })
        .detach();
    cx.spawn(async move |cx| {
        while let Ok(change) = changes.recv().await {
            let mut state = STATE.get();
            match change {
                Change::Native(colors) if state.native != colors => state.native = colors,
                Change::Desktop(portal) if state.portal != portal => state.portal = portal,
                _ => continue,
            }
            // Source availability can change while the resulting palette stays identical.
            if cx.update(|cx| apply(state, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_route_switches_keep_checked_state_and_details_distinct() {
        for light in [false, true] {
            let palette = Palette::resolve(
                Colors {
                    accent: Some(0xb235c1),
                    ..Colors::default()
                },
                Appearance {
                    light: Some(light),
                    ..Appearance::default()
                },
            );
            assert_eq!(palette.route_controls(true), palette);
            let inactive = palette.route_controls(false);
            for color in [
                inactive.accent,
                inactive.on_accent,
                inactive.accent_hover,
                inactive.selected,
            ] {
                assert_eq!(color, resolve::gray(color));
            }
            assert!(contrast(inactive.accent, inactive.on_accent) >= 4.5);
            assert!(contrast(inactive.accent_hover, inactive.on_accent) >= 4.5);
            let opacity = f64::from(crate::INACTIVE_ROUTE_OPACITY);
            let surface = mix(palette.background, palette.card, opacity);
            assert!(contrast(mix(surface, inactive.muted, opacity), surface) >= 4.5);
        }
    }

    #[test]
    fn configured_border_preserves_argb_stops_alongside_omarchy() {
        let border =
            border_gradient(r#"{"gradient":"eed70609 eeffef1b 45deg","set":true}"#).unwrap();
        assert_eq!(border.stops(), &[0xeed70609, 0xeeffef1b]);
        let mut native = Colors::default();
        native.apply_border(border);
        assert_eq!(native.accent, Some(0xd70609));
        native.accent = Some(0x88aaff);
        native.apply_border(border);
        let palette = Palette::resolve(native, Appearance::default());
        assert_eq!(palette.accent, 0x88aaff);
        assert_eq!(palette.meter_gradient, Some(border));
    }

    #[test]
    fn transparent_stops_and_legacy_border_strings_are_supported() {
        let border =
            border_gradient(r#"{"str":"0 0x8ffeeff FFabcdef whole_monitor -90deg"}"#).unwrap();
        assert_eq!(border.stops(), &[0, 0x08ffeeff, 0xffabcdef]);
        let mut native = Colors::default();
        native.apply_border(border);
        assert_eq!(
            Palette::resolve(native, Appearance::default()),
            Palette {
                meter_gradient: Some(border),
                ..OLED
            }
        );
        for angle in ["0deg", "45deg", "90deg", "180deg", "270deg"] {
            let with_angle = format!("0 0x8ffeeff FFabcdef {angle}");
            assert_eq!(MeterGradient::parse(&with_angle), Some(border));
        }
        assert_eq!(MeterGradient::parse("0 0x8ffeeff FFabcdef"), Some(border));
    }

    #[test]
    fn single_color_and_unusable_borders_fall_back_to_a_solid_meter() {
        let mut native = Colors::default();
        native.apply_border(MeterGradient::parse("ff558877 0deg").unwrap());
        assert_eq!(native.accent, Some(0x558877));
        assert_eq!(native.meter_gradient, None);
        assert_eq!(
            border_gradient(r#"{"gradient":"ff558877 ffffffff","set":false}"#),
            None
        );
        for text in [
            "",
            "0000ffff",
            "ff558877 gg112233",
            "12deg",
            "ff112233 1.2.3deg",
            "ff112233 90deg ff445566",
            "00001111 00002222",
            &"ff112233 ".repeat(11),
        ] {
            assert_eq!(MeterGradient::parse(text), None, "{text}");
        }
        assert_eq!(
            MeterGradient::parse(&"ff112233 ".repeat(10))
                .unwrap()
                .stops()
                .len(),
            10
        );
    }

    #[test]
    fn a_replaced_omarchy_theme_is_reread_and_malformed_state_falls_back() {
        let root = env::temp_dir().join(tributary_sdk::new_id());
        std::fs::create_dir(&root).unwrap();
        let state = root.join("state.toml");
        let config = root.join("legacy.toml");
        std::fs::write(&config, "color4 = '#f49870'\n").unwrap();
        let sources = NativeSources {
            palettes: vec![state.clone(), config],
            socket: None,
            gtk_config: None,
            gnome_session: false,
        };
        assert_eq!(sources.read().omarchy.unwrap().accent, Some(0xf49870));
        std::fs::write(&state, "accent = '#8cb371'\nbackground = '#180101'\n").unwrap();
        assert_eq!(sources.read().omarchy.unwrap().accent, Some(0x8cb371));
        let next = root.join("next.toml");
        std::fs::write(&next, "accent = '#7e75dc'\n").unwrap();
        std::fs::rename(next, &state).unwrap();
        assert_eq!(sources.read().omarchy.unwrap().accent, Some(0x7e75dc));
        std::fs::write(&state, "accent = [").unwrap();
        assert_eq!(sources.read().omarchy.unwrap().accent, Some(0xf49870));
        let native = sources.read();
        assert_eq!(native.gtk, None);
        assert_eq!(native.hyprland, None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn system_palette_remains_readable_in_light_and_dark_modes() {
        for (surface, native_accent) in [(0xf7f2ea, 0xffdddd), (0x080f13, 0x091123)] {
            let colors = Colors {
                background: Some(surface),
                accent: Some(native_accent),
                ..Colors::default()
            };
            let p = Palette::resolve(colors, Appearance::default());
            assert_eq!(p.background, surface);
            for bg in [
                p.background,
                p.panel,
                p.card,
                p.control,
                p.hover,
                p.selected,
            ] {
                assert!(contrast(p.text, bg) >= 4.5);
                assert!(contrast(p.muted, bg) >= 4.5);
            }
            assert!(contrast(p.accent, p.control) >= 3.);
            assert!(contrast(p.accent_text, p.hover) >= 4.5);
            assert!(contrast(p.accent, p.on_accent) >= 4.5);
            assert!(contrast(p.accent_hover, p.on_accent) >= 4.5);
        }
        assert_eq!(
            Palette::resolve(Colors::default(), Appearance::default()),
            OLED
        );
    }

    #[test]
    fn gtk_portal_follows_its_own_namespace_and_resets_when_withdrawn() {
        let mut values = PortalSettings::from([(
            APPEARANCE.into(),
            HashMap::from([
                ("color-scheme".into(), 1u32.to_variant()),
                ("accent-color".into(), (0.9, 0.8, 0.7).to_variant()),
            ]),
        )]);
        let mut state = ThemeState::default();
        state.prefs.source = ThemeSource::Gtk;
        state.portal = PortalColors::from_settings(&values);
        assert!(!state.available(ThemeSource::Gtk));
        assert_eq!(state.resolve(), OLED);

        values.insert(
            GTK_INTERFACE.into(),
            HashMap::from([
                ("accent-color".into(), "purple".to_variant()),
                ("color-scheme".into(), "prefer-light".to_variant()),
            ]),
        );
        state.portal = PortalColors::from_settings(&values);
        assert!(state.available(ThemeSource::Gtk));
        let light = state.resolve();
        assert_eq!(light.background, 0xf6f6f5);
        assert_eq!(light.accent, readable(0x9141ac, light.control, 3.));

        // The native GTK file defines only the scheme; its portal still has the accent.
        state.native.gtk = Some(Appearance {
            light: Some(false),
            accent: None,
        });
        let dark = state.resolve();
        assert_eq!(dark.background, OLED.background);
        assert_eq!(dark.accent, readable(0x9141ac, dark.control, 3.));
        state.native.gtk = None;

        values.insert(
            GTK_INTERFACE.into(),
            HashMap::from([("icon-theme".into(), "Adwaita".to_variant())]),
        );
        state.portal = PortalColors::from_settings(&values);
        assert!(!state.available(ThemeSource::Gtk));
        assert_eq!(state.resolve(), OLED);
    }

    #[test]
    fn portal_supplies_light_and_accent_and_ignores_unset_color() {
        let mut settings = HashMap::from([
            ("accent-color".into(), (0.0, 0.5, 1.0).to_variant()),
            ("color-scheme".into(), 2u32.to_variant()),
        ]);
        let host = appearance(&settings);
        assert_eq!(
            host,
            Appearance {
                light: Some(true),
                accent: Some(0x0080ff)
            }
        );
        let native = Colors {
            accent: Some(0x691745),
            ..Colors::default()
        };
        assert_eq!(Palette::resolve(native, host).accent, 0x691745);
        settings.insert("accent-color".into(), (-1., -1., -1.).to_variant());
        assert_eq!(appearance(&settings).accent, None);
        for (value, expected) in [(1u32, Some(false)), (0, None), (3, None)] {
            settings.insert("color-scheme".into(), value.to_variant());
            assert_eq!(appearance(&settings).light, expected);
        }
    }
}
