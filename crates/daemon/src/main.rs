mod audio_status;
mod engine;
mod gain;
mod hyprland;
mod media_player;
mod meter;
mod output_meter;
mod peak_delivery;
mod shortcuts;
mod spectrum;
mod startup;
mod storage;
mod tray;

use anyhow::{Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tributary_sdk::{
    PATH, SERVICE, Snapshot,
    mixer::{MAX_INPUT_GAIN, MAX_PLAYBACK_GAIN},
    model::Config,
};
use zbus::{fdo, object_server::SignalEmitter};

type SharedSnapshot = Arc<Mutex<Arc<Snapshot>>>;

struct Router {
    mixer_control: engine::mixer::MixerControl,
    config_changed: Arc<AtomicBool>,
    path: PathBuf,
    recovery_notice: Option<String>,
    native_shortcuts: Arc<hyprland::Manager>,
    snapshot: SharedSnapshot,
    writer: async_lock::Mutex<()>,
    status: audio_status::AudioStatus,
    peaks: Arc<Mutex<peak_delivery::MeterFrames>>,
    subscriptions: Arc<peak_delivery::Subscriptions>,
    shortcuts: Arc<shortcuts::Shortcuts>,
}

#[zbus::interface(name = "audio.fluid.Tributary1")]
impl Router {
    fn configuration(&self) -> fdo::Result<String> {
        let snapshot = self.snapshot.lock().unwrap().clone();
        serde_json::to_string(&*snapshot).map_err(failed)
    }

    async fn replace_configuration(
        &self,
        revision: u64,
        configuration: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        // Serialize writers, but let the graph and other clients keep reading
        // the last durable snapshot throughout validation, fsync and rename.
        let writer = self.writer.lock().await;
        let previous = self.snapshot.lock().unwrap().clone();
        if revision != previous.revision {
            return Err(failed("Configuration changed. Reload and try again."));
        }
        let path = self.path.clone();
        let configuration = configuration.to_owned();
        let (next, actions_changed) = blocking::unblock(move || {
            let config: Config = serde_json::from_str(&configuration).map_err(invalid)?;
            config.validate().map_err(invalid)?;
            let previous_login = previous.config.preferences.start_at_login;
            let login = config.preferences.start_at_login;
            let config_root = path
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| failed("Invalid configuration path"))?;
            if login != previous_login {
                startup::configure(config_root, login).map_err(failed)?;
            }
            if let Err(error) = save(&path, &config) {
                if login != previous_login
                    && let Err(rollback) = startup::configure(config_root, previous_login)
                {
                    eprintln!("Restoring the login preference: {rollback}");
                }
                return Err(failed(error));
            }
            let actions_changed = hyprland::actions_changed(&previous.config, &config);
            Ok((
                Snapshot {
                    revision: revision + 1,
                    config,
                },
                actions_changed,
            ))
        })
        .await?;
        let revision = next.revision;
        *self.snapshot.lock().unwrap() = Arc::new(next);
        let wake_engine = !self.config_changed.swap(true, Ordering::AcqRel);
        drop(writer);
        // The main loop reads the newest committed revision. Its timer also
        // retries a contended snapshot or a write made during reconnection.
        if wake_engine {
            self.mixer_control.refresh();
        }
        if actions_changed {
            self.native_shortcuts.config_changed();
        }
        if let Err(error) = Self::changed(&emitter, revision).await {
            eprintln!("Cannot signal configuration change: {error}");
        }
        Ok(revision)
    }

    async fn set_app_volume(
        &self,
        key: &str,
        gain: f64,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        let command =
            engine::mixer::Command::Application(key.into(), volume(gain, MAX_PLAYBACK_GAIN)?);
        self.playback_volume(command, gain, connection).await
    }

    async fn set_app_balance(&self, key: &str, position: f64) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Application(
                key.into(),
                balance(position)?,
            ))
            .await
            .map_err(failed)
    }

    async fn set_app_mute(&self, key: &str, muted: bool) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Application(
                key.into(),
                engine::mixer::Setting::Mute(muted),
            ))
            .await
            .map_err(failed)
    }

    async fn set_stream_volume(
        &self,
        key: &str,
        gain: f64,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        let command = engine::mixer::Command::Stream(key.into(), volume(gain, MAX_PLAYBACK_GAIN)?);
        self.playback_volume(command, gain, connection).await
    }

    async fn set_stream_balance(&self, key: &str, position: f64) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Stream(
                key.into(),
                balance(position)?,
            ))
            .await
            .map_err(failed)
    }

    async fn set_stream_mute(&self, key: &str, muted: bool) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Stream(
                key.into(),
                engine::mixer::Setting::Mute(muted),
            ))
            .await
            .map_err(failed)
    }

    async fn select_output(&self, key: &str) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Output(key.into()))
            .await
            .map_err(failed)
    }

    async fn select_input(&self, key: &str) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Input(key.into()))
            .await
            .map_err(failed)?;
        // Writing default.configured.audio.source only requests a change.
        // Wait off the PipeWire thread for the effective default to follow.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            let status = self.status.read();
            let selected = status
                .mixer
                .as_ref()
                .and_then(|m| m.selected_input.as_deref());
            if selected == Some(key) {
                return Ok(());
            }
            if !status.connected || std::time::Instant::now() >= deadline {
                return Err(failed(format!(
                    "Input selection was not confirmed for {key}"
                )));
            }
            async_io::Timer::after(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn set_pause_on_unplug(&self, enabled: bool) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::PauseOnUnplug(enabled))
            .await
            .map_err(failed)
    }

    async fn route_stream(&self, key: &str, output: &str) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::Route(key.into(), output.into()))
            .await
            .map_err(failed)
    }

    async fn set_input_volume(&self, key: &str, gain: f64) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::InputControl(
                key.into(),
                volume(gain, MAX_INPUT_GAIN)?,
            ))
            .await
            .map_err(failed)
    }

    async fn set_output_volume(&self, key: &str, gain: f64) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::OutputControl(
                key.into(),
                volume(gain, MAX_PLAYBACK_GAIN)?,
            ))
            .await
            .map_err(failed)
    }

    async fn set_output_balance(&self, key: &str, position: f64) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::OutputControl(
                key.into(),
                balance(position)?,
            ))
            .await
            .map_err(failed)
    }

    async fn mute_all_inputs(&self) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::MuteAllInputs)
            .await
            .map_err(failed)
    }

    async fn set_input_mute(&self, key: &str, muted: bool) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::InputControl(
                key.into(),
                engine::mixer::Setting::Mute(muted),
            ))
            .await
            .map_err(failed)
    }

    async fn set_output_mute(&self, key: &str, muted: bool) -> fdo::Result<()> {
        self.mixer_control
            .request(engine::mixer::Command::OutputControl(
                key.into(),
                engine::mixer::Setting::Mute(muted),
            ))
            .await
            .map_err(failed)
    }

    fn audio_status(&self) -> fdo::Result<String> {
        let mut status = (*self.status.read()).clone();
        if let Some(notice) = &self.recovery_notice {
            status.error = Some(match status.error {
                Some(audio_error) => format!("{audio_error} · {notice}"),
                None => notice.clone(),
            });
        }
        let bank = self.peaks.lock().unwrap().bank.clone();
        for (key, tap) in &bank.taps {
            let span = tap.block_span_ns();
            if span > 0 {
                status.meter_block_ns.insert(key.clone(), span);
            }
        }
        serde_json::to_string(&status).map_err(failed)
    }

    fn peaks(&self) -> fdo::Result<String> {
        let frame = self.peaks.lock().unwrap().peaks.clone();
        serde_json::to_string(&*frame).map_err(failed)
    }

    fn vu_levels(&self) -> fdo::Result<String> {
        let mut levels = tributary_sdk::metering::VuLevels::new();
        let bank = self.peaks.lock().unwrap().bank.clone();
        bank.read_vu(&mut levels);
        serde_json::to_string(&levels).map_err(failed)
    }

    fn fast_levels(&self, key: &str) -> fdo::Result<(u64, Vec<f64>, Vec<f64>)> {
        Ok(self.tap(key)?.latest())
    }

    async fn spectrum(
        &self,
        key: &str,
        channel: u32,
    ) -> fdo::Result<tributary_sdk::spectrum::SpectrumFrame> {
        let tap = self.tap(key)?;
        tap.spectrum(channel as usize).await.map_err(failed)
    }

    async fn audition_band(
        &self,
        key: &str,
        band: i32,
        revision: u64,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        let owner = header
            .sender()
            .ok_or_else(|| invalid("Missing session bus sender"))?
            .to_string();
        let expected = if band == -1 {
            None
        } else {
            let index = usize::try_from(band).map_err(invalid)?;
            let snapshot = self.snapshot.lock().unwrap();
            if snapshot.revision != revision {
                return Err(failed("EQ changed during audition"));
            }
            let eq = snapshot.config.effective_output_equalizer(key);
            if !eq.enabled {
                return Err(failed("Enable output processing to audition a band"));
            }
            Some((
                index,
                *eq.bands
                    .get(index)
                    .ok_or_else(|| invalid("Band does not exist"))?,
            ))
        };
        self.mixer_control
            .request(engine::mixer::Command::Audition {
                output: key.to_owned(),
                owner,
                expected,
            })
            .await
            .map_err(failed)
    }

    async fn output_levels(&self, key: &str) -> fdo::Result<tributary_sdk::mixer::OutputLevels> {
        let (_, tap) = self.output_tap(key)?;
        tap.next().await.map_err(failed)
    }

    async fn output_spectrum(
        &self,
        key: &str,
        channel: u32,
    ) -> fdo::Result<(
        tributary_sdk::spectrum::SpectrumFrame,
        tributary_sdk::spectrum::SpectrumFrame,
    )> {
        self.analyze_output(
            key,
            channel,
            tributary_sdk::spectrum::FFT_SIZE as u32,
            "hann",
        )
        .await
    }

    async fn analyze_output(
        &self,
        key: &str,
        channel: u32,
        size: u32,
        window: &str,
    ) -> fdo::Result<(
        tributary_sdk::spectrum::SpectrumFrame,
        tributary_sdk::spectrum::SpectrumFrame,
    )> {
        let (channels, tap) = self.output_tap(key)?;
        if channel as usize >= channels {
            return Err(invalid("Channel is outside this output's channel bank"));
        }
        tap.spectra
            .spectra(channel as usize, size, window)
            .await
            .map_err(failed)
    }

    async fn configure_shortcuts(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        if self.native_shortcuts.available() {
            return self.native_shortcuts.assign().map_err(failed);
        }
        let snapshot = self.snapshot.lock().unwrap().clone();
        self.shortcuts
            .configure(connection, (*snapshot).clone())
            .await
            .map_err(failed)
    }

    async fn shortcut_settings(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<String> {
        let settings = if self.native_shortcuts.available() {
            self.native_shortcuts.settings().map_err(failed)?
        } else {
            let config = self.snapshot.lock().unwrap().config.clone();
            self.shortcuts
                .settings(connection, &config)
                .await
                .map_err(failed)?
        };
        serde_json::to_string(&settings).map_err(failed)
    }

    fn assign_shortcuts(&self) -> fdo::Result<()> {
        self.native_shortcuts.assign().map_err(failed)
    }

    fn set_shortcut(&self, action: &str, chord: &str) -> fdo::Result<()> {
        self.native_shortcuts.set(action, chord).map_err(failed)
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
    async fn audio_status_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, revision: u64) -> zbus::Result<()>;
}

impl Router {
    async fn playback_volume(
        &self,
        command: engine::mixer::Command,
        gain: f64,
        connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        if let Some(pid) = self
            .mixer_control
            .request_with_player(command)
            .await
            .map_err(failed)?
        {
            media_player::sync_volume(connection, pid, gain).await;
        }
        Ok(())
    }

    fn output_tap(&self, key: &str) -> fdo::Result<(usize, Arc<output_meter::Tap>)> {
        self.peaks
            .lock()
            .unwrap()
            .bank
            .outputs
            .get(key)
            .cloned()
            .ok_or_else(|| invalid("This output has no running processor"))
    }

    fn tap(&self, key: &str) -> fdo::Result<meter::Tap> {
        self.peaks
            .lock()
            .unwrap()
            .bank
            .taps
            .get(key)
            .cloned()
            .ok_or_else(|| invalid("No active meter for that device or route"))
    }

    fn subscribe(
        &self,
        kind: peak_delivery::Kind,
        rate: u8,
        header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        let max_rate = kind.max_rate();
        if rate > max_rate {
            return Err(invalid(format!(
                "Maximum meter subscription rate is {max_rate} Hz"
            )));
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

fn balance(position: f64) -> fdo::Result<engine::mixer::Setting> {
    if !(-1.0..=1.0).contains(&position) {
        return Err(invalid("Balance must be between -1 (left) and +1 (right)"));
    }
    Ok(engine::mixer::Setting::Balance(position as f32))
}

fn volume(gain: f64, maximum: f32) -> fdo::Result<engine::mixer::Setting> {
    if !(0.0..=f64::from(maximum)).contains(&gain) {
        return Err(invalid(format!(
            "Linear gain must be between 0 and {maximum}"
        )));
    }
    Ok(engine::mixer::Setting::Volume(gain as f32))
}

#[test]
fn playback_and_capture_enforce_their_own_linear_gain_limits() {
    for (limit, top) in [(MAX_PLAYBACK_GAIN, 8.), (MAX_INPUT_GAIN, 4.)] {
        assert!(volume(top, limit).is_ok());
        for invalid in [-0.1, top + 0.01, f64::NAN, f64::INFINITY] {
            assert!(volume(invalid, limit).is_err());
        }
    }
}

fn save(path: &Path, config: &impl serde::Serialize) -> Result<()> {
    storage::save(path, config)
}

fn main() -> Result<()> {
    let path = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("Set XDG_CONFIG_HOME or HOME")?
        .join("tributary/config.json");
    let (config, recovery_notice) = storage::load(&path)?;
    if let Some(notice) = &recovery_notice {
        eprintln!("{notice}");
    }
    let snapshot = Arc::new(Mutex::new(Arc::new(Snapshot {
        revision: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_micros() as u64,
        config,
    })));
    let (status, changes) = audio_status::AudioStatus::new();
    let peaks = Arc::new(Mutex::new(peak_delivery::MeterFrames::default()));
    let subscriptions = Arc::new(peak_delivery::Subscriptions::default());
    let shortcuts = Arc::new(shortcuts::Shortcuts::default());
    let native_shortcuts = hyprland::Manager::new(&path, snapshot.clone())?;
    let mixer_control = engine::mixer::MixerControl::default();
    let config_changed = Arc::new(AtomicBool::new(true));
    let connection = zbus::blocking::connection::Builder::session()?
        .name(SERVICE)?
        .serve_at(
            PATH,
            Router {
                mixer_control: mixer_control.clone(),
                config_changed: config_changed.clone(),
                native_shortcuts: native_shortcuts.clone(),
                path,
                recovery_notice,
                snapshot: snapshot.clone(),
                writer: async_lock::Mutex::new(()),
                status: status.clone(),
                peaks: peaks.clone(),
                subscriptions: subscriptions.clone(),
                shortcuts: shortcuts.clone(),
            },
        )?
        .build()?;
    native_shortcuts.watch();
    shortcuts::listen(connection.clone(), shortcuts);
    audio_status::notify(connection.clone(), changes);
    peak_delivery::start(connection, subscriptions, peaks.clone());
    tray::start(snapshot.clone());
    engine::run(snapshot, status, peaks, mixer_control, config_changed)
}
