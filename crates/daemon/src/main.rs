mod engine;
mod gain;
mod meter;
mod peak_delivery;
mod shortcuts;
mod startup;
mod tray;

use anyhow::{Context, Result};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tributary_sdk::{PATH, SERVICE, Snapshot, Status, model::Config};
use zbus::{fdo, object_server::SignalEmitter};

struct Router {
    path: PathBuf,
    snapshot: Arc<Mutex<Snapshot>>,
    status: Arc<Mutex<Status>>,
    peaks: Arc<Mutex<peak_delivery::MeterFrames>>,
    subscriptions: Arc<peak_delivery::Subscriptions>,
    shortcuts: Arc<shortcuts::Shortcuts>,
}

#[zbus::interface(name = "audio.fluid.Tributary1")]
impl Router {
    fn configuration(&self) -> fdo::Result<String> {
        serde_json::to_string(&*self.snapshot.lock().unwrap()).map_err(failed)
    }

    async fn replace_configuration(
        &self,
        revision: u64,
        configuration: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        let config: Config = serde_json::from_str(configuration).map_err(invalid)?;
        config.validate().map_err(invalid)?;
        let revision = {
            let mut snapshot = self.snapshot.lock().unwrap();
            if revision != snapshot.revision {
                return Err(fdo::Error::Failed(
                    "Configuration changed. Reload and try again.".into(),
                ));
            }
            let next = Snapshot {
                revision: revision + 1,
                config,
            };
            let previous_login = snapshot.config.preferences.start_at_login;
            let login = next.config.preferences.start_at_login;
            let config_root = self
                .path
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| failed("Invalid configuration path"))?;
            if login != previous_login {
                startup::configure(config_root, login).map_err(failed)?;
            }
            if let Err(error) = save(&self.path, &next.config) {
                if login != previous_login
                    && let Err(rollback) = startup::configure(config_root, previous_login)
                {
                    eprintln!("Restoring the login preference: {rollback}");
                }
                return Err(failed(error));
            }
            *snapshot = next;
            snapshot.revision
        };
        if let Err(error) = Self::changed(&emitter, revision).await {
            eprintln!("Cannot signal configuration change: {error}");
        }
        Ok(revision)
    }

    fn audio_status(&self) -> fdo::Result<String> {
        serde_json::to_string(&*self.status.lock().unwrap()).map_err(failed)
    }

    fn peaks(&self) -> fdo::Result<String> {
        serde_json::to_string(&self.peaks.lock().unwrap().peaks).map_err(failed)
    }

    fn vu_levels(&self) -> fdo::Result<String> {
        serde_json::to_string(&self.peaks.lock().unwrap().vu).map_err(failed)
    }

    async fn configure_shortcuts(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        let snapshot = self.snapshot.lock().unwrap().clone();
        self.shortcuts
            .configure(connection, snapshot)
            .await
            .map_err(failed)
    }

    fn subscribe_peaks(
        &self,
        rate: u8,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.subscribe(peak_delivery::Kind::Peak, rate, header)
    }

    fn subscribe_vu(
        &self,
        rate: u8,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.subscribe(peak_delivery::Kind::Vu, rate, header)
    }

    #[zbus(signal)]
    async fn vu_changed(emitter: &SignalEmitter<'_>, rate: u8, frame: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn peaks_changed(emitter: &SignalEmitter<'_>, rate: u8, frame: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, revision: u64) -> zbus::Result<()>;
}

impl Router {
    fn subscribe(
        &self,
        kind: peak_delivery::Kind,
        rate: u8,
        header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        if rate > 25 {
            return Err(invalid("Maximum peak subscription rate is 25 Hz"));
        }
        let sender = header
            .sender()
            .ok_or_else(|| invalid("Missing session bus sender"))?;
        self.subscriptions.set(sender.to_owned().into(), kind, rate);
        Ok(())
    }
}

fn failed(error: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}
fn invalid(error: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::InvalidArgs(error.to_string())
}

fn save(path: &Path, config: &Config) -> Result<()> {
    let parent = path
        .parent()
        .context("Configuration needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(".config.json.tmp");
    let mut file = File::create(&temporary)?;
    serde_json::to_writer_pretty(&mut file, config)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(temporary, path)?;
    Ok(())
}

fn main() -> Result<()> {
    let path = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("Set XDG_CONFIG_HOME or HOME")?
        .join("tributary/config.json");
    let config = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Config>(&bytes)
            .with_context(|| format!("Reading {}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(error) => return Err(error.into()),
    };
    config.validate()?;
    let snapshot = Arc::new(Mutex::new(Snapshot {
        revision: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_micros() as u64,
        config,
    }));
    let status = Arc::new(Mutex::new(Status::default()));
    let peaks = Arc::new(Mutex::new(peak_delivery::MeterFrames::default()));
    let subscriptions = Arc::new(peak_delivery::Subscriptions::default());
    let shortcuts = Arc::new(shortcuts::Shortcuts::default());
    let connection = zbus::blocking::connection::Builder::session()?
        .name(SERVICE)?
        .serve_at(
            PATH,
            Router {
                path,
                snapshot: snapshot.clone(),
                status: status.clone(),
                peaks: peaks.clone(),
                subscriptions: subscriptions.clone(),
                shortcuts: shortcuts.clone(),
            },
        )?
        .build()?;
    shortcuts::listen(connection.clone(), shortcuts);
    peak_delivery::start(connection, subscriptions, peaks.clone());
    tray::start(snapshot.clone());
    engine::run(snapshot, status, peaks);
    Ok(())
}
