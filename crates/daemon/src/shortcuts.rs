use anyhow::{Context, Result, bail};
use futures_lite::{StreamExt, future};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tributary_sdk::{
    Client, Snapshot, new_id,
    shortcuts::{ShortcutAction, ShortcutBackend, ShortcutSettings, actions, suggested_chords},
};
use zbus::{
    Connection, Proxy,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const GLOBAL: &str = "org.freedesktop.portal.GlobalShortcuts";

#[derive(Default)]
pub struct Shortcuts {
    session: Mutex<Option<Session>>,
    configure_lock: async_lock::Mutex<()>,
}

struct Session {
    path: OwnedObjectPath,
    bindings: Vec<(String, String)>,
}

impl Shortcuts {
    pub async fn configure(&self, conn: &Connection, snapshot: Snapshot) -> Result<()> {
        let _lock = self.configure_lock.lock().await;
        let bindings: Vec<_> = actions(&snapshot.config)
            .map(|(action, description)| (action.id(), description))
            .collect();
        if bindings.is_empty() {
            bail!("Create a device before assigning shortcuts");
        }
        let portal = portal(conn).await?;
        let previous = self
            .session
            .lock()
            .unwrap()
            .as_ref()
            .filter(|session| session.bindings == bindings)
            .map(|session| session.path.clone());
        if let Some(path) = previous
            && portal.get_property::<u32>("version").await.unwrap_or(1) >= 2
        {
            let opened: zbus::Result<()> = portal
                .call(
                    "ConfigureShortcuts",
                    &(&path, "", HashMap::<&str, Value<'_>>::new()),
                )
                .await;
            if opened.is_ok() {
                return Ok(());
            }
            // A restarted portal no longer knows the old session. Rebind below.
        }
        self.bind(conn, &portal, bindings, true).await
    }

    async fn bind(
        &self,
        conn: &Connection,
        portal: &Proxy<'_>,
        bindings: Vec<(String, String)>,
        suggest: bool,
    ) -> Result<()> {
        let session = create_session(conn, portal).await?;
        let assigned = if suggest {
            list_bindings(conn, portal, &session)
                .await
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        let mut suggestions = suggested_chords();
        let shortcuts: Vec<_> = bindings
            .iter()
            .map(|(id, description)| {
                let mut options =
                    HashMap::from([("description", Value::from(description.as_str()))]);
                if suggest
                    && !assigned.contains_key(id)
                    && let Some(chord) = suggestions.next()
                {
                    options.insert("preferred_trigger", Value::from(chord.portal_trigger()));
                }
                (id.as_str(), options)
            })
            .collect();
        let bound = request(conn, portal, "BindShortcuts", |options| {
            (&session, &shortcuts, "", std::mem::take(options))
        })
        .await;
        if let Err(error) = bound {
            close(conn, &session).await;
            return Err(error);
        }
        let previous = self.session.lock().unwrap().replace(Session {
            path: session,
            bindings,
        });
        if let Some(previous) = previous {
            close(conn, &previous.path).await;
        }
        Ok(())
    }

    /// Ask the desktop for the actual (localized) accelerators, including changes in its chooser.
    pub async fn settings(&self, conn: &Connection) -> Result<ShortcutSettings> {
        if hyprland_desktop() {
            // The Hyprland portal advertises actions but has no assignment dialog.
            // Native installs use the compositor backend before reaching this path.
            return Ok(ShortcutSettings::new(ShortcutBackend::Unavailable));
        }
        let _lock = self.configure_lock.lock().await;
        let portal = portal(conn).await?;
        if portal.get_property::<u32>("version").await.is_err() {
            return Ok(ShortcutSettings::new(ShortcutBackend::Unavailable));
        }
        let existing = self
            .session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.path.clone());
        if let Some(path) = existing {
            if let Ok(bindings) = list_bindings(conn, &portal, &path).await {
                return Ok(ShortcutSettings {
                    bindings,
                    ..ShortcutSettings::new(ShortcutBackend::Portal)
                });
            }
            close(conn, &path).await;
            self.session.lock().unwrap().take();
        }
        let path = create_session(conn, &portal).await?;
        let bindings = match list_bindings(conn, &portal, &path).await {
            Ok(bindings) => bindings,
            Err(error) => {
                close(conn, &path).await;
                return Err(error);
            }
        };
        self.session.lock().unwrap().replace(Session {
            path,
            bindings: Vec::new(),
        });
        Ok(ShortcutSettings {
            bindings,
            ..ShortcutSettings::new(ShortcutBackend::Portal)
        })
    }

    async fn restore(&self, conn: &Connection, snapshot: Snapshot) -> Result<()> {
        if snapshot.config.devices.is_empty() || hyprland_desktop() {
            return Ok(());
        }
        let settings = self.settings(conn).await?;
        let bindings: Vec<_> = actions(&snapshot.config)
            .map(|(action, label)| (action.id(), label))
            .filter(|(id, _)| settings.bindings.contains_key(id))
            .collect();
        // Only restore keys the user already chose. Newly added actions can be assigned in the pane.
        if !bindings.is_empty() {
            let _lock = self.configure_lock.lock().await;
            if self
                .session
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|s| !s.bindings.is_empty())
            {
                return Ok(());
            }
            self.bind(conn, &portal(conn).await?, bindings, false)
                .await?;
        }
        Ok(())
    }
}

fn hyprland_desktop() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        || std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|d| d.eq_ignore_ascii_case("Hyprland"))
}

async fn portal(conn: &Connection) -> Result<Proxy<'_>> {
    // Unpackaged services do not inherit an application ID from a launcher.
    // The registry call must precede any request to the desktop portal on this peer.
    // Older portals and already identified/sandboxed peers can create sessions directly.
    if !std::path::Path::new("/.flatpak-info").exists() {
        let _ = conn
            .call_method(
                Some(DESKTOP),
                DESKTOP_PATH,
                Some("org.freedesktop.host.portal.Registry"),
                "Register",
                &("audio.fluid.Tributary", HashMap::<&str, Value<'_>>::new()),
            )
            .await;
    }
    Ok(Proxy::new(conn, DESKTOP, DESKTOP_PATH, GLOBAL).await?)
}

async fn create_session(conn: &Connection, portal: &Proxy<'_>) -> Result<OwnedObjectPath> {
    let session_token = format!("session_{}", new_id());
    let mut result = request(conn, portal, "CreateSession", |options| {
        options.insert("session_handle_token", Value::from(session_token.as_str()));
        (std::mem::take(options),)
    })
    .await?;
    let session = String::try_from(
        result
            .remove("session_handle")
            .context("The desktop returned no shortcut session")?,
    )?;
    Ok(OwnedObjectPath::try_from(session)?)
}

type PortalBindings = Vec<(String, HashMap<String, OwnedValue>)>;

async fn list_bindings(
    conn: &Connection,
    portal: &Proxy<'_>,
    path: &OwnedObjectPath,
) -> Result<BTreeMap<String, String>> {
    let mut response = request(conn, portal, "ListShortcuts", |options| {
        (path, std::mem::take(options))
    })
    .await?;
    let value = response
        .remove("shortcuts")
        .context("The desktop returned no shortcut list")?;
    let rows = PortalBindings::try_from(value)?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, mut properties)| {
            let trigger = String::try_from(properties.remove("trigger_description")?).ok()?;
            (!trigger.trim().is_empty()).then_some((id, trigger))
        })
        .collect())
}

async fn request<'a, B>(
    conn: &Connection,
    portal: &Proxy<'_>,
    method: &str,
    arguments: impl FnOnce(&mut HashMap<&'a str, Value<'a>>) -> B,
) -> Result<HashMap<String, OwnedValue>>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let token = format!("request_{}", new_id());
    let sender = conn
        .unique_name()
        .context("The session bus has no unique name")?;
    let sender = sender.as_str().trim_start_matches(':').replace('.', "_");
    let path = format!("{DESKTOP_PATH}/request/{sender}/{token}");
    let pending = Proxy::new(
        conn,
        DESKTOP,
        path.as_str(),
        "org.freedesktop.portal.Request",
    )
    .await?;
    let mut responses = pending.receive_signal("Response").await?;
    let mut options = HashMap::from([("handle_token", Value::new(token.clone()))]);
    let _: OwnedObjectPath = portal.call(method, &arguments(&mut options)).await?;
    let result = future::race(
        async {
            let response = responses
                .next()
                .await
                .context("The desktop ended the shortcut request")?;
            let (code, values) = response
                .body()
                .deserialize::<(u32, HashMap<String, OwnedValue>)>()?;
            if code == 1 {
                bail!("Shortcut setup canceled");
            }
            if code != 0 {
                bail!("The desktop declined the shortcut request");
            }
            Ok(values)
        },
        async {
            async_io::Timer::after(Duration::from_secs(90)).await;
            let _: zbus::Result<()> = pending.call("Close", &()).await;
            bail!("The desktop did not respond to the shortcut request")
        },
    )
    .await?;
    Ok(result)
}

async fn close(conn: &Connection, path: &OwnedObjectPath) {
    if let Ok(proxy) = Proxy::new(
        conn,
        DESKTOP,
        path.as_str(),
        "org.freedesktop.portal.Session",
    )
    .await
    {
        let _: zbus::Result<()> = proxy.call("Close", &()).await;
    }
}

fn activate(client: &Client, id: &str) -> Result<()> {
    let mut snapshot = client.snapshot()?;
    if ShortcutAction::from_id(id).is_some_and(|action| action.activate(&mut snapshot.config)) {
        client.replace(snapshot.revision, &snapshot.config)?;
    }
    Ok(())
}

pub fn listen(bus: zbus::blocking::Connection, shortcuts: Arc<Shortcuts>) {
    std::thread::spawn(move || {
        let run = || -> Result<()> {
            let portal: zbus::blocking::Proxy<'_> = zbus::blocking::proxy::Builder::new(&bus)
                .destination(DESKTOP)?
                .path(DESKTOP_PATH)?
                .interface(GLOBAL)?
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()?;
            let client = Client::connect()?;
            let signals = portal.receive_signal("Activated")?;
            if let Err(error) = future::block_on(shortcuts.restore(bus.inner(), client.snapshot()?))
            {
                eprintln!("Restore desktop shortcuts: {error}");
            }
            for signal in signals {
                let body = signal.body();
                let (path, id, _, _) =
                    body.deserialize::<(ObjectPath<'_>, &str, u64, HashMap<String, OwnedValue>)>()?;
                let is_ours = shortcuts
                    .session
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|session| session.path.as_str() == path.as_str());
                if is_ours && let Err(error) = activate(&client, id) {
                    eprintln!("Shortcut {id}: {error}");
                }
            }
            Ok(())
        };
        if let Err(error) = run() {
            eprintln!("Global shortcuts: {error}");
        }
    });
}
