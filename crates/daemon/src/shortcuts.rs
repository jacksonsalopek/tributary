use anyhow::{Context, Result, bail};
use futures_lite::{StreamExt, future};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tributary_sdk::{
    Client, Snapshot, new_id,
    shortcuts::{ShortcutAction, actions},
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
        let portal = Proxy::new(conn, DESKTOP, DESKTOP_PATH, GLOBAL).await?;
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
        let shortcuts: Vec<_> = bindings
            .iter()
            .map(|(id, description)| {
                (
                    id.as_str(),
                    HashMap::from([("description", Value::from(description.as_str()))]),
                )
            })
            .collect();
        let session_token = format!("session_{}", new_id());
        let mut result = request(conn, &portal, "CreateSession", |options| {
            options.insert("session_handle_token", Value::from(session_token.as_str()));
            (std::mem::take(options),)
        })
        .await?;
        let session = String::try_from(
            result
                .remove("session_handle")
                .context("The desktop returned no shortcut session")?,
        )?;
        let session = OwnedObjectPath::try_from(session)?;
        let bound = request(conn, &portal, "BindShortcuts", |options| {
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
            for signal in portal.receive_signal("Activated")? {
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
