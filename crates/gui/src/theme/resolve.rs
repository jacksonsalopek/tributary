use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct ThemeState {
    pub prefs: Preferences,
    pub portal: PortalColors,
    pub native: NativeColors,
}

impl ThemeState {
    pub fn available(&self, source: ThemeSource) -> bool {
        match source {
            ThemeSource::Auto => true,
            ThemeSource::Omarchy => self.native.omarchy.is_some(),
            ThemeSource::Hyprland => self.native.hyprland.is_some(),
            ThemeSource::Gtk => self.native.gtk.is_some() || self.portal.gtk.is_some(),
        }
    }

    pub fn resolve(self) -> Palette {
        let native_gtk = self.native.gtk.unwrap_or_default();
        let portal_gtk = self.portal.gtk.unwrap_or_default();
        let gtk = Appearance {
            light: native_gtk.light.or(portal_gtk.light),
            accent: native_gtk.accent.or(portal_gtk.accent),
        };
        let mut host = Appearance {
            light: self.portal.appearance.light.or(gtk.light),
            accent: None,
        };
        let mut colors = Colors::default();
        if self.prefs.system {
            match self.prefs.source {
                ThemeSource::Auto => {
                    colors = self.native.omarchy.unwrap_or_default();
                    if let Some(border) = self.native.hyprland {
                        colors.apply_border(border);
                    }
                    host.accent = self.portal.appearance.accent.or(gtk.accent);
                }
                ThemeSource::Hyprland => {
                    if let Some(border) = self.native.hyprland {
                        colors.apply_border(border);
                    }
                }
                ThemeSource::Omarchy => colors = self.native.omarchy.unwrap_or_default(),
                ThemeSource::Gtk => {
                    host.light = gtk.light.or(host.light);
                    host.accent = gtk.accent;
                }
            }
        } else {
            colors.accent = Some(self.prefs.primary);
        }

        // Hyprland exposes colors but no light/dark preference. When the
        // desktop has no preference, a theme background supplies its polarity.
        let native_light = self.native.omarchy.and_then(|c| c.background).map(is_light);
        let light = match self.prefs.mode {
            ColorMode::Light => true,
            ColorMode::Dark => false,
            ColorMode::Match => colors
                .background
                .map(is_light)
                .or(host.light)
                .or(native_light)
                .unwrap_or(false),
        };
        host.light = Some(light);
        if colors.background.is_some_and(|bg| is_light(bg) != light) {
            colors.background = None;
            colors.foreground = None;
        }
        let palette = Palette::resolve(colors, host);
        if self.prefs.minimal {
            palette.minimal()
        } else {
            palette
        }
    }
}

fn is_light(color: u32) -> bool {
    ink(color) == 0
}

/// Ink for the gain slider in the route card, including its keyboard focus ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GainColors {
    pub rail: u32,
    pub fill: u32,
    pub thumb: u32,
    pub detail: u32,
    pub hover: u32,
    pub focus: u32,
}

impl Palette {
    pub(crate) fn gain_colors(self, enabled: bool, muted: bool) -> GainColors {
        if enabled && !muted {
            return GainColors {
                rail: self.border,
                fill: self.accent,
                thumb: self.text,
                detail: self.muted,
                hover: self.hover,
                focus: self.accent,
            };
        }

        let surface = gray(self.card);
        let rail = gray(self.border);
        let hover = gray(self.hover);
        let ink = gray(self.text);
        let dim = mix(surface, ink, 0.36);
        // The card already dims its children when disabled. Start with full
        // text ink there so the percentage and focus ring remain legible.
        let (fill_contrast, thumb, detail) = if enabled {
            (
                3.,
                readable(gray(self.muted), hover, 4.5),
                readable(dim, surface, 4.5),
            )
        } else {
            (5., ink, ink)
        };
        GainColors {
            rail,
            fill: readable(dim, rail, fill_contrast),
            thumb,
            detail,
            hover,
            focus: thumb,
        }
    }

    fn minimal(self) -> Self {
        // Desaturate the actual surfaces and derive every control from a
        // neutral primary. Warning and error colors retain their meaning.
        let colors = Colors {
            background: Some(gray(self.background)),
            foreground: Some(gray(self.text)),
            accent: Some(if is_light(self.background) {
                0x454545
            } else {
                0xcacaca
            }),
            warning: Some(self.meter_warning),
            danger: Some(self.meter_clip),
            ..Colors::default()
        };
        let mut mono = Self::resolve(colors, Appearance::default());
        let [_, r, g, b] = self.meter_fill.to_be_bytes();
        let fill = if r.max(g).max(b) - r.min(g).min(b) < 24 {
            OLED.meter_fill
        } else {
            self.meter_fill
        };
        mono.meter_fill = readable(fill, mono.control, 3.);
        mono
    }
}

// Neutral sRGB with the same relative luminance as the original surface.
pub(super) fn gray(color: u32) -> u32 {
    let y = luminance(color);
    let value = if y <= 0.0031308 {
        12.92 * y
    } else {
        1.055 * y.powf(1. / 2.4) - 0.055
    };
    (value * 255.).round() as u32 * 0x010101
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_gain_stays_neutral_readable_and_distinct_in_minimal_color() {
        for background in [0x000000, 0xffffff, 0x321544, 0xffe8b1] {
            let theme = Palette::resolve(
                Colors {
                    background: Some(background),
                    accent: Some(0xf46120),
                    ..Colors::default()
                },
                Appearance::default(),
            );
            for palette in [theme, theme.minimal()] {
                let active = palette.gain_colors(true, false);
                let muted = palette.gain_colors(true, true);
                assert_eq!(active.fill, palette.accent);
                assert_ne!(muted.fill, active.fill);
                for color in [
                    muted.fill,
                    muted.rail,
                    muted.thumb,
                    muted.detail,
                    muted.focus,
                    muted.hover,
                ] {
                    let [_, r, g, b] = color.to_be_bytes();
                    assert_eq!((r, g), (g, b));
                }
                assert!(contrast(muted.fill, muted.rail) >= 3.);
                assert!(contrast(muted.detail, palette.card) >= 4.5);
                assert!(contrast(muted.thumb, muted.hover) >= 4.5);

                let disabled = palette.gain_colors(false, false);
                assert_eq!(disabled, palette.gain_colors(false, true));
                let opacity = f64::from(crate::INACTIVE_ROUTE_OPACITY);
                let dim_card = mix(palette.panel, palette.card, opacity);
                let dim_rail = mix(dim_card, disabled.rail, opacity);
                let dim_hover = mix(dim_card, disabled.hover, opacity);
                assert!(contrast(mix(dim_card, disabled.detail, opacity), dim_card) >= 4.5);
                assert!(contrast(mix(dim_rail, disabled.fill, opacity), dim_rail) >= 3.);
                assert!(contrast(mix(dim_hover, disabled.focus, opacity), dim_hover) >= 3.);
            }
        }
    }

    fn desktop() -> ThemeState {
        ThemeState {
            native: NativeColors {
                omarchy: Some(Colors {
                    background: Some(0x161114),
                    foreground: Some(0xfceefa),
                    accent: Some(0xcaa4c9),
                    ..Colors::default()
                }),
                hyprland: MeterGradient::parse("ff00e9c8 ff6272ef 90deg"),
                gtk: Some(Appearance {
                    light: Some(true),
                    accent: Some(0x5159a9),
                }),
            },
            portal: PortalColors {
                appearance: Appearance {
                    light: Some(false),
                    accent: Some(0xa85005),
                },
                gtk: None,
            },
            ..ThemeState::default()
        }
    }

    #[test]
    fn automatic_and_explicit_sources_apply_their_own_colors() {
        let mut state = desktop();
        let auto = state.resolve();
        assert_eq!(auto.background, 0x161114);
        assert_eq!(auto.accent, 0xcaa4c9);
        assert_eq!(auto.meter_gradient, state.native.hyprland);
        state.prefs.source = ThemeSource::Hyprland;
        assert_eq!(state.resolve().accent, 0x00e9c8);
        state.prefs.source = ThemeSource::Omarchy;
        assert_eq!(state.resolve().accent, auto.accent);
        assert_eq!(state.resolve().meter_gradient, None);
        state.prefs.source = ThemeSource::Gtk;
        assert!(is_light(state.resolve().background));
        assert_eq!(state.resolve().accent, 0x5159a9);
        state.native.gtk = None;
        assert!(!state.available(ThemeSource::Gtk));
        assert_eq!(state.resolve(), OLED);
        state.prefs.source = ThemeSource::Auto;
        state.native = NativeColors::default();
        let fallback = state.resolve();
        assert_eq!(fallback.accent, readable(0xa85005, fallback.control, 3.));
        assert!(state.available(ThemeSource::Auto));
    }

    #[test]
    fn explicit_scheme_overrides_the_source_and_custom_color_survives_desktop_changes() {
        let mut state = desktop();
        state.prefs.mode = ColorMode::Light;
        assert!(is_light(state.resolve().background));
        state.native.omarchy.as_mut().unwrap().background = Some(0xffeeee);
        state.prefs.mode = ColorMode::Dark;
        assert_eq!(state.resolve().background, OLED.background);
        state.prefs = Preferences {
            system: false,
            primary: 0xdb68ba,
            ..Preferences::default()
        };
        let custom = state.resolve();
        assert_eq!(custom.accent, state.prefs.primary);
        assert_eq!(custom.meter_gradient, None);
        assert_eq!(custom.background, OLED.background);
        state.portal.appearance = Appearance {
            light: Some(true),
            accent: Some(0xffffff),
        };
        let updated = state.resolve();
        assert!(is_light(updated.background));
        assert_eq!(
            updated.accent,
            readable(state.prefs.primary, updated.control, 3.)
        );
        state.prefs.mode = ColorMode::Dark;
        assert_eq!(state.resolve(), custom);
    }

    #[test]
    fn analyzer_follows_the_accent_and_keeps_both_traces_legible() {
        let mut state = desktop();
        state.prefs.system = false;
        for mode in [ColorMode::Light, ColorMode::Dark] {
            state.prefs.mode = mode;
            state.prefs.primary = 0xff0022;
            let red = AnalyzerColors::new(state.resolve(), false);
            state.prefs.primary = 0x0044ff;
            let blue = AnalyzerColors::new(state.resolve(), false);
            assert_ne!(red.post, blue.post);
            assert_ne!(red.pre, blue.pre);
            for colors in [red, blue] {
                assert!(contrast(colors.surface, colors.post) >= 6.);
                assert!(contrast(colors.surface, colors.pre) >= 4.5);
            }
        }
    }

    #[test]
    fn minimal_color_makes_controls_neutral_and_keeps_a_visible_solid_meter() {
        let mut state = desktop();
        state.prefs.minimal = true;
        for mode in [ColorMode::Dark, ColorMode::Light] {
            state.prefs.mode = mode;
            for primary in [0x000000, 0xffffff, 0x686868, 0x90d8fd] {
                state.prefs.primary = primary;
                for system in [false, true] {
                    state.prefs.system = system;
                    let p = state.resolve();
                    assert_eq!(p.meter_gradient, None);
                    let graph = AnalyzerColors::new(p, true);
                    assert_ne!(graph.pre, graph.post);
                    for color in [
                        graph.surface,
                        graph.grid,
                        graph.axis,
                        graph.pre,
                        graph.post,
                        graph.response,
                        graph.cross,
                        p.background,
                        p.panel,
                        p.card,
                        p.control,
                        p.hover,
                        p.border,
                        p.text,
                        p.muted,
                        p.accent,
                        p.accent_text,
                        p.on_accent,
                        p.accent_hover,
                        p.selected,
                        p.jack,
                    ] {
                        let [_, r, g, b] = color.to_be_bytes();
                        assert_eq!((r, g), (g, b));
                    }
                    let [_, r, g, b] = p.meter_fill.to_be_bytes();
                    assert!(r != g || g != b);
                    assert!(contrast(p.meter_fill, p.control) >= 3.);
                    assert!(contrast(p.accent, p.control) >= 3.);
                    assert!(contrast(p.accent, p.on_accent) >= 4.5);
                    assert!(contrast(p.muted, p.panel) >= 4.5);
                }
            }
        }
    }
}
