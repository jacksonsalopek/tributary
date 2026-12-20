use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};
use tributary_sdk::{PATH, Peaks};
use zbus::{
    blocking::{Connection, fdo::DBusProxy},
    names::{BusName, OwnedUniqueName},
};

#[derive(Default)]
pub struct MeterFrames {
    pub peaks: Arc<Peaks>,
    pub bank: Arc<MeterBank>,
}

#[derive(Default)]
pub struct MeterBank {
    pub taps: BTreeMap<String, crate::meter::Tap>,
    pub outputs: BTreeMap<String, (usize, Arc<crate::output_meter::Tap>)>,
}

impl MeterBank {
    pub fn read_vu(&self, levels: &mut tributary_sdk::metering::VuLevels) {
        levels.retain(|id, _| self.taps.contains_key(id));
        for (key, tap) in &self.taps {
            if let Some(values) = levels.get_mut(key) {
                tap.vu_into(values);
            } else {
                let mut values = Vec::new();
                tap.vu_into(&mut values);
                levels.insert(key.clone(), values);
            }
        }
    }
}

pub use tributary_sdk::metering::MeterKind as Kind;

#[derive(Default)]
pub struct Subscriptions {
    state: Mutex<Subscribers>,
    changed: Condvar,
}

#[derive(Default)]
struct Subscribers {
    owners: HashMap<(OwnedUniqueName, Kind), u8>,
    deadlines: HashMap<(Kind, u8), Instant>,
}

impl Subscriptions {
    pub fn set(&self, name: OwnedUniqueName, kind: Kind, rate: u8) {
        let mut state = self.state.lock().unwrap();
        let old = if rate == 0 {
            state.owners.remove(&(name, kind))
        } else {
            state.owners.insert((name, kind), rate)
        };
        if old.unwrap_or(0) == rate {
            return;
        }
        if let Some(old) = old
            && !state
                .owners
                .iter()
                .any(|((_, k), &other)| *k == kind && other == old)
        {
            state.deadlines.remove(&(kind, old));
        }
        if rate != 0 {
            state
                .deadlines
                .entry((kind, rate))
                .or_insert_with(Instant::now);
        }
        self.changed.notify_one();
    }

    fn wait_for_rates(&self) -> Vec<(Kind, u8)> {
        let mut state = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let mut due = Vec::new();
            for (&(kind, rate), deadline) in &mut state.deadlines {
                if *deadline <= now {
                    due.push((kind, rate));
                    let interval = Duration::from_secs_f64(1.0 / f64::from(rate));
                    *deadline += interval;
                    if *deadline <= now {
                        *deadline = now + interval;
                    }
                }
            }
            if !due.is_empty() {
                return due;
            }
            state = match state.deadlines.values().min() {
                Some(&deadline) => self.changed.wait_timeout(state, deadline - now).unwrap().0,
                None => self.changed.wait(state).unwrap(),
            };
        }
    }
}

pub fn start(
    connection: Connection,
    subscriptions: Arc<Subscriptions>,
    peaks: Arc<Mutex<MeterFrames>>,
) {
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
                    entries.set(name.to_owned().into(), Kind::Peak, 0);
                    entries.set(name.to_owned().into(), Kind::Vu, 0);
                }
            }
            Ok(())
        };
        if let Err(error) = cleanup() {
            eprintln!("Peak subscriber disconnect watcher: {error}");
        }
    });
    thread::spawn(move || {
        let mut levels = BTreeMap::new();
        loop {
            let rates = subscriptions.wait_for_rates();
            let mut peak_json = None;
            let mut vu_json = None;
            for (kind, rate) in rates {
                let frame = match kind {
                    Kind::Peak => peak_json.get_or_insert_with(|| {
                        let frame = peaks.lock().unwrap().peaks.clone();
                        serde_json::to_string(&*frame).expect("finite peaks")
                    }),
                    Kind::Vu => vu_json.get_or_insert_with(|| {
                        let bank = peaks.lock().unwrap().bank.clone();
                        bank.read_vu(&mut levels);
                        serde_json::to_string(&levels).expect("finite levels")
                    }),
                };
                // A Flatpak can broadcast on its service interface, while the bus proxy
                // can filter unicast signals addressed to an external client's unique name.
                if let Err(error) = connection.emit_signal(
                    None::<&str>,
                    PATH,
                    "audio.fluid.Tributary1",
                    kind.signal_name(),
                    &(rate, frame.as_str()),
                ) {
                    eprintln!("Sending peaks: {error}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_changes_preserve_other_subscribers_deadlines() {
        let subscriptions = Subscriptions::default();
        let first = OwnedUniqueName::try_from(":1.42").unwrap();
        let second = OwnedUniqueName::try_from(":1.43").unwrap();
        subscriptions.set(first.clone(), Kind::Peak, 12);
        assert_eq!(subscriptions.wait_for_rates(), [(Kind::Peak, 12)]);
        let deadline = subscriptions.state.lock().unwrap().deadlines[&(Kind::Peak, 12)];
        subscriptions.set(second.clone(), Kind::Peak, 12);
        subscriptions.set(first.clone(), Kind::Peak, 25);
        {
            let state = subscriptions.state.lock().unwrap();
            assert_eq!(state.deadlines[&(Kind::Peak, 12)], deadline);
            assert_eq!(state.deadlines.len(), 2);
        }
        subscriptions.set(first, Kind::Peak, 0);
        assert_eq!(subscriptions.state.lock().unwrap().deadlines.len(), 1);
        subscriptions.set(second, Kind::Peak, 0);
        assert!(subscriptions.state.lock().unwrap().deadlines.is_empty());
    }
    #[test]
    fn stopping_one_meter_preserves_another_for_the_same_client() {
        let subscriptions = Subscriptions::default();
        let owner = OwnedUniqueName::try_from(":1.42").unwrap();
        subscriptions.set(owner.clone(), Kind::Peak, 12);
        subscriptions.set(owner.clone(), Kind::Vu, 12);
        subscriptions.set(owner, Kind::Peak, 0);
        assert_eq!(subscriptions.wait_for_rates(), [(Kind::Vu, 12)]);
    }
}
