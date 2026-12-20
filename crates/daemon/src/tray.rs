use ksni::{
    blocking::{Handle, TrayMethods},
    menu::{CheckmarkItem, StandardItem},
};
use std::{collections::HashMap, thread, time::Duration};
use tributary_sdk::{Client, model::Device};

struct Tray {
    devices: Vec<Device>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "audio.fluid.Tributary".into()
    }
    fn icon_name(&self) -> String {
        "audio.fluid.Tributary".into()
    }
    fn title(&self) -> String {
        "Tributary".into()
    }

    fn activate(&mut self, _: i32, _: i32) {
        open_window("--quick-mixer");
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let mut menu: Vec<_> = [
            ("Quick Mixer", "--quick-mixer"),
            ("Open Mixer", "--mixer"),
            ("Open Routing", "--routing"),
        ]
        .into_iter()
        .map(|(label, flag)| {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |_| open_window(flag)),
                ..Default::default()
            }
            .into()
        })
        .collect();
        if !self.devices.is_empty() {
            menu.push(ksni::MenuItem::Separator);
        }
        menu.extend(self.devices.iter().map(|device| {
            let id = device.id.clone();
            CheckmarkItem {
                label: device.name.clone(),
                checked: device.enabled,
                activate: Box::new(move |tray: &mut Tray| {
                    if let Err(error) = toggle(&id) {
                        eprintln!("Tray toggle: {error}");
                    } else if let Some(item) = tray.devices.iter_mut().find(|item| item.id == id) {
                        item.enabled = !item.enabled;
                    }
                }),
                ..Default::default()
            }
            .into()
        }));
        menu
    }
}

pub(crate) fn open_window(flag: &'static str) {
    thread::spawn(move || {
        let result = std::env::current_exe().and_then(|path| {
            std::process::Command::new(path.with_file_name("tributary"))
                .arg(flag)
                .status()
        });
        if let Err(error) = result {
            eprintln!("Opening Tributary: {error}");
        }
    });
}

fn toggle(id: &str) -> anyhow::Result<()> {
    let client = Client::connect()?;
    let mut snapshot = client.snapshot()?;
    let Some(device) = snapshot.config.device_mut(id) else {
        return Ok(());
    };
    device.enabled = !device.enabled;
    client.replace(snapshot.revision, &snapshot.config)?;
    Ok(())
}

fn notify_background() -> zbus::Result<()> {
    let connection = zbus::blocking::Connection::session()?;
    let notifications = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )?;
    let hints = HashMap::<String, zbus::zvariant::Value<'_>>::new();
    let _id: u32 = notifications.call(
        "Notify",
        &(
            "Tributary",
            0u32,
            "audio.fluid.Tributary",
            "Tributary is running in the background",
            "Virtual audio routing stays available when the window closes.",
            Vec::<&str>::new(),
            hints,
            5000i32,
        ),
    )?;
    Ok(())
}

pub fn start(snapshot: crate::SharedSnapshot) {
    thread::spawn(move || {
        let mut active: Option<Handle<Tray>> = None;
        let mut last_revision = None;
        let mut notified = false;
        let mut retry_at = std::time::Instant::now();
        loop {
            let next = snapshot.lock().unwrap().clone();
            if next.config.preferences.show_tray {
                if active.as_ref().is_some_and(Handle::is_closed) {
                    active = None;
                }
                if let Some(handle) = &active {
                    if last_revision != Some(next.revision) {
                        handle.update(|tray| tray.devices = next.config.devices.clone());
                    }
                } else if std::time::Instant::now() >= retry_at {
                    retry_at = std::time::Instant::now() + Duration::from_secs(5);
                    let tray = Tray {
                        devices: next.config.devices.clone(),
                    };
                    active = tray
                        .disable_dbus_name(std::path::Path::new("/.flatpak-info").exists())
                        .spawn()
                        .ok();
                    if active.is_none() && !notified {
                        let _ = notify_background();
                        notified = true;
                    }
                }
            } else {
                notified = false;
                if let Some(handle) = active.take() {
                    handle.shutdown().wait();
                }
            }
            last_revision = Some(next.revision);
            thread::sleep(Duration::from_millis(600));
        }
    });
}
