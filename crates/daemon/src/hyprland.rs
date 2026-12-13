//! Session-local Hyprland bindings. Only the user's selected combinations are persisted.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Once},
    time::Duration,
};
use tributary_sdk::{
    Snapshot,
    model::Config,
    shortcuts::{
        ShortcutAction, ShortcutBackend, ShortcutChord, ShortcutSettings, actions, suggested_chords,
    },
};
use xkbcommon::xkb;

type Bindings = BTreeMap<String, String>;
const OWNER: &str = "audio.fluid.Tributary/";
const LUA_TABLE: &str = "_G.__audio_fluid_Tributary_bindings";

#[derive(Deserialize)]
struct Binding {
    description: String,
    key: String,
    modmask: u32,
    #[serde(default)]
    submap: String,
    #[serde(default)]
    catch_all: bool,
    #[serde(default)]
    keycode: u32,
    #[serde(default)]
    ignore_mods: bool,
    #[serde(default)]
    submap_universal: serde_json::Value,
    #[serde(skip)]
    physical_symbols: Vec<xkb::Keysym>,
}

impl Binding {
    fn owner(&self) -> Option<&str> {
        self.description.strip_prefix(OWNER)
    }

    fn matches(&self, chord: &ShortcutChord) -> bool {
        (self.submap.is_empty()
            || self.submap_universal.as_bool() == Some(true)
            || self.submap_universal.as_str() == Some("true"))
            && (self.ignore_mods || self.modmask == mask(chord))
            && (self.catch_all || self.same_key(chord))
    }
    fn same_key(&self, chord: &ShortcutChord) -> bool {
        let symbol = xkb::keysym_from_name(&chord.key, xkb::KEYSYM_CASE_INSENSITIVE);
        self.key.eq_ignore_ascii_case(&chord.key)
            || (!self.key.is_empty()
                && xkb::keysym_from_name(&self.key, xkb::KEYSYM_CASE_INSENSITIVE) == symbol)
            || self.physical_symbols.contains(&symbol)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Keyboard {
    rules: String,
    model: String,
    layout: String,
    variant: String,
    options: String,
}
#[derive(Deserialize)]
struct Devices {
    keyboards: Vec<Keyboard>,
}

fn resolve_physical_keys(bindings: &mut [Binding], keyboards: Vec<Keyboard>) -> Result<()> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keyboards = if keyboards.is_empty() {
        vec![Keyboard::default()]
    } else {
        keyboards
    };
    for k in keyboards {
        let names = [&k.rules, &k.model, &k.layout, &k.variant, &k.options];
        ensure!(
            names.iter().all(|n| !n.contains('\0')),
            "Invalid keyboard layout"
        );
        let map = xkb::Keymap::new_from_names(
            &context,
            &k.rules,
            &k.model,
            &k.layout,
            &k.variant,
            Some(k.options),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .context("Cannot check physical keyboard shortcuts")?;
        for binding in bindings.iter_mut().filter(|b| b.keycode != 0) {
            let code = xkb::Keycode::new(binding.keycode);
            // Per-device layouts can map one physical key to different keysyms.
            for layout in 0..map.num_layouts_for_key(code) {
                for level in 0..map.num_levels_for_key(code, layout) {
                    binding
                        .physical_symbols
                        .extend(map.key_get_syms_by_level(code, layout, level));
                }
            }
        }
    }
    Ok(())
}

fn mask(chord: &ShortcutChord) -> u32 {
    u32::from(chord.shift)
        | (u32::from(chord.ctrl) << 2)
        | (u32::from(chord.alt) << 3)
        | (u32::from(chord.super_key) << 6)
}

fn key(chord: &ShortcutChord, separator: &str) -> String {
    [
        (chord.ctrl, "CTRL"),
        (chord.alt, "ALT"),
        (chord.shift, "SHIFT"),
        (chord.super_key, "SUPER"),
    ]
    .into_iter()
    .filter_map(|(present, caption)| present.then_some(caption))
    .collect::<Vec<_>>()
    .join(separator)
}

struct Desktop(PathBuf);

impl Desktop {
    fn discover() -> Option<Self> {
        if Path::new("/.flatpak-info").exists() {
            return None;
        }
        let root = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join("hypr");
        if let Some(sig) = env::var_os("HYPRLAND_INSTANCE_SIGNATURE") {
            let path = root.join(sig);
            if path.join(".socket.sock").exists() {
                return Some(Self(path));
            }
        }
        if let Ok(name) = env::var("XDG_CURRENT_DESKTOP")
            && !name.is_empty()
            && !name.split(':').any(|n| n.eq_ignore_ascii_case("Hyprland"))
        {
            return None;
        }
        let wayland = env::var("WAYLAND_DISPLAY").ok();
        let mut candidates = fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.join(".socket.sock").exists()
                    && fs::read_to_string(path.join("hyprland.lock")).is_ok_and(|info| {
                        let mut lines = info.lines();
                        lines
                            .next()
                            .and_then(|pid| pid.parse::<u32>().ok())
                            .is_some_and(|pid| Path::new("/proc").join(pid.to_string()).exists())
                            && wayland
                                .as_deref()
                                .is_none_or(|wanted| lines.next() == Some(wanted))
                    })
            });
        let first = candidates.next()?;
        candidates.next().is_none().then_some(Self(first))
    }

    fn request(&self, command: &str) -> Result<String> {
        let mut stream =
            UnixStream::connect(self.0.join(".socket.sock")).context("Cannot reach Hyprland")?;
        let timeout = Some(Duration::from_secs(2));
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        stream.write_all(command.as_bytes())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut reply = String::new();
        stream.take(8 * 1024 * 1024).read_to_string(&mut reply)?;
        Ok(reply)
    }

    fn change(&self, command: &str) -> Result<()> {
        let reply = self.request(command)?;
        ensure!(
            reply.trim() == "ok",
            "Hyprland could not apply this shortcut"
        );
        Ok(())
    }

    fn bindings(&self) -> Result<Vec<Binding>> {
        let mut binds: Vec<Binding> = serde_json::from_str(&self.request("j/binds")?)?;
        if binds.iter().any(|b| b.keycode != 0) {
            let devices: Devices = serde_json::from_str(&self.request("j/devices")?)?;
            resolve_physical_keys(&mut binds, devices.keyboards)?;
        }
        Ok(binds)
    }

    fn lua(&self) -> Result<bool> {
        Ok(self.request("/eval return")?.trim() == "ok")
    }

    fn add(&self, lua: bool, id: &str, chord: &ShortcutChord, program: &Path) -> Result<()> {
        let program = program.to_str().context("Invalid launcher path")?;
        ensure!(
            !program.chars().any(char::is_control),
            "Invalid launcher path"
        );
        let action = ShortcutAction::from_id(id).context("This action is no longer available")?;
        let command = format!(
            "'{}' {}",
            program.replace('\'', "'\\''"),
            action.command_args().join(" ")
        );
        let description = format!("{OWNER}{id}");
        if lua {
            let spec = format!("{} + {}", key(chord, " + "), chord.key);
            let spec = if mask(chord) == 0 {
                chord.key.clone()
            } else {
                spec
            };
            let quoted = serde_json::to_string(&command)?;
            self.change(&format!("/eval {LUA_TABLE}={LUA_TABLE} or {{}}; {LUA_TABLE}['{spec}']=hl.bind('{spec}',hl.dsp.exec_cmd({quoted}),{{description='{description}'}})"))
        } else {
            self.change(&format!(
                "/keyword bindd {},{},{description},exec,{command}",
                key(chord, " "),
                chord.key
            ))
        }
    }

    fn remove(&self, lua: bool, binding: &Binding, all: &[Binding]) -> Result<()> {
        let mods = [(4, "CTRL"), (8, "ALT"), (1, "SHIFT"), (64, "SUPER")]
            .into_iter()
            .filter_map(|(bit, modifier)| (binding.modmask & bit != 0).then_some(modifier))
            .collect::<Vec<_>>();
        // The legacy API unbinds by key and modifier mask. Never use it on a shared chord.
        let shared = all
            .iter()
            .filter(|other| {
                other.submap == binding.submap
                    && other.modmask == binding.modmask
                    && other.key.eq_ignore_ascii_case(&binding.key)
            })
            .count()
            > 1;
        ensure!(
            binding
                .key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "Invalid shortcut key"
        );
        if lua {
            let spec = mods
                .into_iter()
                .chain([binding.key.as_str()])
                .collect::<Vec<_>>()
                .join(" + ");
            let fallback = if shared {
                "error('Shared shortcut')".to_owned()
            } else {
                format!("hl.unbind('{spec}')")
            };
            self.change(&format!("/eval local k='{spec}'; if {LUA_TABLE} and {LUA_TABLE}[k] then {LUA_TABLE}[k]:remove(); {LUA_TABLE}[k]=nil else {fallback} end"))
        } else {
            ensure!(!shared, "This shortcut is also in use by another binding");
            self.change(&format!(
                "/keyword unbind {},{}",
                mods.join(" "),
                binding.key
            ))
        }
    }
}

pub struct Manager {
    file: PathBuf,
    program: PathBuf,
    state: Arc<Mutex<Snapshot>>,
    operation: Mutex<()>,
    watching: Once,
}

impl Manager {
    pub fn new(config: &Path, state: Arc<Mutex<Snapshot>>) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            file: config.with_file_name("shortcuts.json"),
            program: env::current_exe()?.with_file_name("tributaryctl"),
            state,
            operation: Mutex::new(()),
            watching: Once::new(),
        }))
    }

    pub fn available(&self) -> bool {
        Desktop::discover().is_some()
    }

    fn load(&self) -> Result<Bindings> {
        match fs::read(&self.file) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).context("Cannot read saved shortcuts")?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Bindings::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, bindings: &Bindings) -> Result<()> {
        super::save(&self.file, bindings)
    }

    fn valid_actions(&self) -> HashSet<String> {
        actions(&self.state.lock().unwrap().config)
            .map(|(action, _)| action.id())
            .collect()
    }

    /// Also recovers if the daemon exited between a compositor update and persisting the selection.
    fn apply(&self, desktop: &Desktop, saved: &Bindings) -> Result<ShortcutSettings> {
        let mut settings = ShortcutSettings::new(ShortcutBackend::Hyprland);
        settings.bindings = saved.clone();
        let mut list = desktop.bindings()?;
        if saved.is_empty() && list.iter().all(|b| b.owner().is_none()) {
            return Ok(settings);
        }
        let lua = desktop.lua()?;
        let mut removed = false;
        for binding in &list {
            let Some(id) = binding.owner() else { continue };
            let desired = saved.get(id).and_then(|s| s.parse::<ShortcutChord>().ok());
            if desired.as_ref().is_some_and(|c| {
                binding.matches(c) && !list.iter().any(|b| b.owner() != Some(id) && b.matches(c))
            }) {
                continue;
            }
            match desktop.remove(lua, binding, &list) {
                Ok(()) => removed = true,
                Err(e) => {
                    settings.issues.insert(id.to_owned(), e.to_string());
                }
            }
        }
        if removed {
            list = desktop.bindings()?;
        }
        let valid = self.valid_actions();
        for (id, value) in saved {
            let result = (|| -> Result<()> {
                ensure!(valid.contains(id), "This action is no longer available");
                let chord: ShortcutChord = value.parse()?;
                ensure!(
                    !list
                        .iter()
                        .any(|b| b.matches(&chord) && b.owner() != Some(id)),
                    "This shortcut is already in use"
                );
                if !list
                    .iter()
                    .any(|b| b.matches(&chord) && b.owner() == Some(id))
                {
                    desktop.add(lua, id, &chord, &self.program)?;
                    list = desktop.bindings()?;
                    ensure!(
                        list.iter()
                            .any(|b| b.matches(&chord) && b.owner() == Some(id)),
                        "Hyprland could not register this shortcut"
                    );
                }
                Ok(())
            })();
            if let Err(e) = result {
                settings.issues.insert(id.clone(), e.to_string());
            }
        }
        Ok(settings)
    }

    fn sync(&self) -> Result<ShortcutSettings> {
        let _lock = self.operation.lock().unwrap();
        let desktop = Desktop::discover().context("Hyprland is unavailable")?;
        let mut saved = self.load()?;
        let valid = self.valid_actions();
        let len = saved.len();
        saved.retain(|id, _| valid.contains(id));
        if saved.len() != len {
            self.save(&saved)?;
        }
        self.apply(&desktop, &saved)
    }

    pub fn settings(&self) -> Result<ShortcutSettings> {
        self.sync()
    }

    pub fn assign(self: &Arc<Self>) -> Result<()> {
        self.watch();
        let _lock = self.operation.lock().unwrap();
        let desktop = Desktop::discover().context("Hyprland is unavailable")?;
        let ids = actions(&self.state.lock().unwrap().config)
            .map(|(action, _)| action.id())
            .collect::<Vec<_>>();
        let live = desktop.bindings()?;
        let previous = self.load()?;
        let mut next = previous.clone();
        let mut occupied: HashSet<_> = previous.values().cloned().collect();
        let mut candidates = suggested_chords().filter(|chord| {
            !live.iter().any(|b| {
                b.matches(chord)
                    // Some compositor versions omit ignore_mods in the JSON listing.
                    // Prefer a wholly unused key for an automatically suggested assignment.
                    || (b.owner().is_none() && b.same_key(chord))
            })
        });
        let mut exhausted = false;
        for id in ids {
            if next.contains_key(&id) {
                continue;
            }
            let Some(value) = candidates
                .by_ref()
                .map(|c| c.to_string())
                .find(|s| occupied.insert(s.clone()))
            else {
                exhausted = true;
                break;
            };
            next.insert(id, value);
        }
        let result = (|| {
            let settings = self.apply(&desktop, &next)?;
            let mut issue = None;
            for (id, message) in settings.issues {
                if !previous.contains_key(&id) {
                    next.remove(&id);
                    issue = Some(message);
                }
            }
            if next != previous {
                self.save(&next)?;
            }
            Ok(issue)
        })();
        let issue = match result {
            Ok(issue) => issue,
            Err(err) => {
                self.rollback(&desktop, &previous);
                return Err(err);
            }
        };
        if let Some(issue) = issue {
            bail!("{issue}");
        }
        ensure!(
            !exhausted,
            "All suggested shortcuts are in use. Choose a different combination for the remaining actions."
        );
        Ok(())
    }

    fn rollback(&self, desktop: &Desktop, previous: &Bindings) {
        if let Err(error) = self.apply(desktop, previous) {
            eprintln!("Restoring shortcuts: {error}");
        }
    }

    pub fn set(self: &Arc<Self>, id: &str, value: &str) -> Result<()> {
        self.watch();
        let _lock = self.operation.lock().unwrap();
        let desktop = Desktop::discover().context("Hyprland is unavailable")?;
        let previous = self.load()?;
        ensure!(
            self.valid_actions().contains(id),
            "This action is no longer available"
        );
        let mut next = previous.clone();
        if value.is_empty() {
            next.remove(id);
        } else {
            let chord: ShortcutChord = value.parse()?;
            let value = chord.to_string();
            ensure!(
                !previous.iter().any(|(other, v)| other != id && v == &value),
                "This shortcut is already assigned"
            );
            ensure!(
                !desktop
                    .bindings()?
                    .iter()
                    .any(|b| b.matches(&chord) && b.owner() != Some(id)),
                "This shortcut is already in use"
            );
            next.insert(id.to_owned(), value);
        }
        let result = (|| {
            let settings = self.apply(&desktop, &next)?;
            if let Some(error) = settings.issues.get(id) {
                bail!("{error}");
            }
            if next != previous {
                self.save(&next)?;
            }
            Ok(())
        })();
        if result.is_err() {
            // Restore the last durable assignment if registration or the atomic save failed.
            self.rollback(&desktop, &previous);
        }
        result
    }

    pub fn config_changed(&self) {
        if self.file.exists()
            && self.available()
            && let Err(e) = self.sync()
        {
            eprintln!("Refreshing shortcuts: {e}");
        }
    }

    pub fn watch(self: &Arc<Self>) {
        if Path::new("/.flatpak-info").exists()
            || (!self.available()
                && env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none()
                && !self.file.exists())
        {
            return;
        }
        self.watching.call_once(|| {
            let manager = self.clone();
            std::thread::spawn(move || manager.watch_events());
        });
    }

    fn watch_events(&self) {
        loop {
            if let Some(desktop) = Desktop::discover()
                && let Ok(socket) = UnixStream::connect(desktop.0.join(".socket2.sock"))
            {
                // Subscribe first so a reload during reconciliation cannot be missed.
                if let Err(e) = self.sync() {
                    eprintln!("Restoring shortcuts: {e}");
                }
                for line in BufReader::new(socket).lines().map_while(Result::ok) {
                    if line.starts_with("configreloaded>>") {
                        self.config_changed();
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

pub fn actions_changed(before: &Config, after: &Config) -> bool {
    fn ids(config: &Config) -> impl Iterator<Item = (&str, &str)> {
        config.devices.iter().flat_map(|device| {
            std::iter::once("")
                .chain(device.sources.iter().map(|s| s.id.as_str()))
                .map(|route| (device.id.as_str(), route))
        })
    }
    !ids(before).eq(ids(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_keys_and_wildcards_respect_modifier_and_submap_scope() {
        let mut entries:Vec<Binding>=serde_json::from_str(r#"[
            {"description":"physical", "keycode":75,"key":"","modmask":4},
            {"description":"wild","key":"","modmask":8,"catch_all":true},
            {"description":"all modes","key":"F9","submap":"tools","submap_universal":"true","modmask":0,"ignore_mods":true},
            {"description":"other mode","key":"F9","submap":"tools","modmask":4}
        ]"#).unwrap();
        resolve_physical_keys(
            &mut entries,
            vec![Keyboard {
                layout: "us".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let ctrl: ShortcutChord = "Ctrl+F9".parse().unwrap();
        let alt: ShortcutChord = "Alt+F9".parse().unwrap();
        assert!(entries[0].matches(&ctrl));
        assert!(!entries[0].matches(&alt));
        assert!(entries[1].matches(&alt));
        assert!(entries[2].matches(&ctrl));
        assert!(!entries[3].matches(&ctrl));
    }
}
