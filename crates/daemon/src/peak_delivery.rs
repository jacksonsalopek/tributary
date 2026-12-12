use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tributary_sdk::{PATH, Peaks};
use zbus::{
    blocking::{Connection, fdo::DBusProxy},
    names::{BusName, OwnedUniqueName},
};

#[derive(Default)]
pub struct Subscriptions(Mutex<HashMap<OwnedUniqueName, u8>>);

struct Schedule {
    interval: Duration,
    next: Instant,
}

impl Subscriptions {
    pub fn set(&self, name: OwnedUniqueName, rate: u8) {
        let mut subscriptions = self.0.lock().unwrap();
        if rate == 0 {
            subscriptions.remove(&name);
        } else {
            subscriptions.insert(name, rate);
        }
    }

    fn active_rates(&self) -> HashSet<u8> {
        self.0.lock().unwrap().values().copied().collect()
    }
}

pub fn start(connection: Connection, subscriptions: Arc<Subscriptions>, peaks: Arc<Mutex<Peaks>>) {
    let bus = connection.clone();
    let entries = subscriptions.clone();
    thread::spawn(move || {
        let cleanup = || -> zbus::Result<()> {
            let proxy = DBusProxy::new(&bus)?;
            for signal in proxy.receive_name_owner_changed()? {
                let args = signal.args()?;
                if args.new_owner().is_none()
                    && let BusName::Unique(name) = args.name()
                {
                    entries.set(name.to_owned().into(), 0);
                }
            }
            Ok(())
        };
        if let Err(error) = cleanup() {
            eprintln!("Peak subscriber disconnect watcher: {error}");
        }
    });
    thread::spawn(move || {
        let mut schedules: HashMap<u8, Schedule> = HashMap::new();
        loop {
            let now = Instant::now();
            let active = subscriptions.active_rates();
            schedules.retain(|rate, _| active.contains(rate));
            for rate in active {
                schedules.entry(rate).or_insert_with(|| Schedule {
                    interval: Duration::from_secs_f64(1.0 / f64::from(rate)),
                    next: now,
                });
            }
            let mut frame = None;
            for (&rate, schedule) in &mut schedules {
                if now < schedule.next {
                    continue;
                }
                schedule.next += schedule.interval;
                if schedule.next <= now {
                    schedule.next = now + schedule.interval;
                }
                let frame = frame.get_or_insert_with(|| {
                    serde_json::to_string(&*peaks.lock().unwrap()).expect("Finite peaks")
                });
                // A Flatpak can broadcast on its service interface, while the bus proxy
                // can filter unicast signals addressed to an external client's unique name.
                if let Err(error) = connection.emit_signal(
                    None::<&str>,
                    PATH,
                    "audio.fluid.Tributary1",
                    "PeaksChanged",
                    &(rate, frame.as_str()),
                ) {
                    eprintln!("Sending peaks: {error}");
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    });
}
