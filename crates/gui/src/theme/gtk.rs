use super::{Appearance, hex, read_config};
use gio::{glib, prelude::*};
use std::path::Path;

fn scheme(value: &str) -> Option<bool> {
    match value {
        "dark" | "prefer-dark" => Some(false),
        "light" | "prefer-light" => Some(true),
        _ => None,
    }
}

fn theme_variant(name: &str) -> Option<bool> {
    name.rsplit(['-', ':'])
        .find_map(|part| scheme(&part.to_ascii_lowercase()))
}

fn ini(path: &Path) -> Option<Appearance> {
    let keyfile = glib::KeyFile::new();
    keyfile
        .load_from_data(&read_config(path)?, glib::KeyFileFlags::NONE)
        .ok()?;
    let setting = |name: &str| keyfile.string("Settings", name).ok();
    let prefer_dark = setting("gtk-application-prefer-dark-theme").and_then(|s| match s.as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    });
    Some(Appearance {
        light: setting("gtk-interface-color-scheme")
            .and_then(|s| scheme(&s))
            .or_else(|| (prefer_dark == Some(true)).then_some(false))
            .or_else(|| setting("gtk-theme-name").and_then(|name| theme_variant(&name)))
            .or_else(|| prefer_dark.map(|prefers_dark| !prefers_dark)),
        accent: setting("gtk-accent-color").and_then(|s| hex(&s)),
    })
}

// The GNOME interface schema stores nicknames for libadwaita's nine accent colors.
fn gnome_accent(name: &str) -> Option<u32> {
    Some(match name {
        "blue" => 0x3584e4,
        "teal" => 0x2190a4,
        "green" => 0x3a944a,
        "yellow" => 0xc88800,
        "orange" => 0xed5b00,
        "red" => 0xe62d42,
        "pink" => 0xd56199,
        "purple" => 0x9141ac,
        "slate" => 0x6f8396,
        _ => return None,
    })
}

fn gsettings(gnome_session: bool) -> Option<Appearance> {
    let schema =
        gio::SettingsSchemaSource::default()?.lookup("org.gnome.desktop.interface", true)?;
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    Some(interface_appearance(&settings, &schema, gnome_session))
}

fn interface_appearance(
    settings: &gio::Settings,
    schema: &gio::SettingsSchema,
    gnome_session: bool,
) -> Appearance {
    interface_values(|name| {
        // Installing GTK applications also installs the schema on other desktops.
        // There we only use values the user has actually configured.
        if !schema.has_key(name) {
            None
        } else if gnome_session {
            Some(settings.value(name))
        } else {
            settings.user_value(name)
        }
    })
}

pub(super) fn interface_values(value: impl Fn(&str) -> Option<glib::Variant>) -> Appearance {
    Appearance {
        light: value("color-scheme")
            .and_then(|v| scheme(v.str()?))
            .or_else(|| value("gtk-theme").and_then(|v| theme_variant(v.str()?))),
        accent: value("accent-color").and_then(|v| gnome_accent(v.str()?)),
    }
}

pub(super) fn read(config_dir: &Path, gnome_session: bool) -> Option<Appearance> {
    from_ini(config_dir, gsettings(gnome_session).unwrap_or_default())
}

fn from_ini(config_dir: &Path, fallback: Appearance) -> Option<Appearance> {
    let mut result = fallback;
    for version in ["gtk-3.0", "gtk-4.0"] {
        if let Some(file) = ini(&config_dir.join(version).join("settings.ini")) {
            result = Appearance {
                light: file.light.or(result.light),
                accent: file.accent.or(result.accent),
            };
        }
    }
    (result != Appearance::default()).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn gtk_rereads_each_generation_and_preserves_unset_fields() {
        let root = tempfile::tempdir().unwrap();
        let gnome = Appearance {
            light: Some(true),
            accent: Some(gnome_accent("slate").unwrap()),
        };
        let v3 = root.path().join("gtk-3.0");
        let v4 = root.path().join("gtk-4.0");
        fs::create_dir(&v3).unwrap();
        fs::create_dir(&v4).unwrap();
        assert_eq!(from_ini(root.path(), Appearance::default()), None);
        fs::write(
            v3.join("settings.ini"),
            "[Settings]\ngtk-application-prefer-dark-theme=1\n",
        )
        .unwrap();
        fs::write(
            v4.join("settings.ini"),
            "[Settings]\ngtk-accent-color=#a05683\n",
        )
        .unwrap();
        let read = || from_ini(root.path(), gnome).unwrap();
        assert_eq!(
            read(),
            Appearance {
                light: Some(false),
                accent: Some(0xa05683)
            }
        );
        fs::write(
            v4.join("settings.ini"),
            "[Settings]\ngtk-interface-color-scheme=light\n",
        )
        .unwrap();
        assert_eq!(read(), gnome);
        fs::write(v4.join("settings.ini"), "invalid!").unwrap();
        assert_eq!(read().light, Some(false));
        fs::remove_file(v3.join("settings.ini")).unwrap();
        assert_eq!(read(), gnome);
        assert_eq!(from_ini(root.path(), Appearance::default()), None);
    }

    #[test]
    fn installed_gnome_schemas_only_supply_explicit_settings_on_other_desktops() {
        let Some(schema) = gio::SettingsSchemaSource::default()
            .and_then(|s| s.lookup("org.gnome.desktop.interface", true))
            .filter(|s| s.has_key("accent-color") && s.has_key("color-scheme"))
        else {
            return;
        };
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        let read = || interface_appearance(&settings, &schema, false);
        assert_eq!(read(), Appearance::default());
        settings.set_string("accent-color", "pink").unwrap();
        settings.set_string("color-scheme", "prefer-light").unwrap();
        assert_eq!(
            read(),
            Appearance {
                light: Some(true),
                accent: Some(0xd56199)
            }
        );
        settings.reset("accent-color");
        assert_eq!(read().accent, None);
    }

    #[test]
    fn gtk_theme_names_can_supply_a_dark_variant() {
        assert_eq!(theme_variant("Adwaita:dark"), Some(false));
        assert_eq!(theme_variant("Arc-Dark-solid"), Some(false));
        assert_eq!(theme_variant("Adwaita"), None);
    }
}
