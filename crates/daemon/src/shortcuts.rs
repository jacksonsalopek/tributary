use anyhow::{Context, Result, bail};
use futures_lite::{StreamExt, future};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tributary_sdk::{Client, Snapshot, model::Config, new_id};
use zbus::{
    Connection, Proxy,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const GLOBAL: &str = "org.freedesktop.portal.GlobalShortcuts";

#[derive(Default)]
pub struct Shortcuts {
    path: Mutex<Option<OwnedObjectPath>>,
    configure_lock: async_lock::Mutex<()>,
}

impl Shortcuts {
    pub async fn configure(&self, conn: &Connection, snapshot: Snapshot) -> Result<()> {
        let _lock = self.configure_lock.lock().await;
        let shortcuts = definitions(&snapshot.config);
        if shortcuts.is_empty() {
            bail!("Create a device before assigning shortcuts");
        }
        let portal = Proxy::new(conn, DESKTOP, DESKTOP_PATH, GLOBAL).await?;
        let previous = self.path.lock().unwrap().take();
        if let Some(previous) = previous {
            close(conn, &previous).await;
        }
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
        self.path.lock().unwrap().replace(session);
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

fn definitions(config: &Config) -> Vec<(String, HashMap<&'static str, Value<'static>>)> {
    let mut items = Vec::new();
    for device in &config.devices {
        items.push((
            format!("device-{}", device.id),
            HashMap::from([("description", Value::new(format!("Toggle {}", device.name)))]),
        ));
        for source in &device.sources {
            items.push((
                format!("source-{}/{}", device.id, source.id),
                HashMap::from([(
                    "description",
                    Value::new(format!(
                        "Toggle mute for {} in {}",
                        source.name, device.name
                    )),
                )]),
            ));
        }
    }
    items
}

fn activate(client: &Client, id: &str) -> Result<()> {
    let mut snapshot = client.snapshot()?;
    if let Some(device) = id.strip_prefix("device-") {
        let Some(device) = snapshot
            .config
            .devices
            .iter_mut()
            .find(|item| item.id == device)
        else {
            return Ok(());
        };
        device.enabled = !device.enabled;
    } else if let Some((device, source)) =
        id.strip_prefix("source-").and_then(|id| id.split_once('/'))
    {
        let Some(device) = snapshot
            .config
            .devices
            .iter_mut()
            .find(|item| item.id == device)
        else {
            return Ok(());
        };
        let Some(source) = device.sources.iter_mut().find(|item| item.id == source) else {
            return Ok(());
        };
        source.controls.mute = !source.controls.mute;
    } else {
        return Ok(());
    }
    client.replace(snapshot.revision, &snapshot.config)?;
    Ok(())
}

pub fn listen(bus: zbus::blocking::Connection, shortcuts: Arc<Shortcuts>) {
    std::thread::spawn(move || {
        let run = || -> Result<()> {
            let portal = zbus::blocking::Proxy::new(&bus, DESKTOP, DESKTOP_PATH, GLOBAL)?;
            let client = Client::connect()?;
            for signal in portal.receive_signal("Activated")? {
                let body = signal.body();
                let (path, id, _, _) =
                    body.deserialize::<(ObjectPath<'_>, &str, u64, HashMap<String, OwnedValue>)>()?;
                let is_ours = shortcuts
                    .path
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|session| session.as_str() == path.as_str());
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
