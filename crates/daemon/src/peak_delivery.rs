use std::{
    collections::HashMap,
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
pub struct Subscriptions {
    state: Mutex<Subscribers>,
    changed: Condvar,
}

#[derive(Default)]
struct Subscribers {
    owners: HashMap<OwnedUniqueName, u8>,
    deadlines: HashMap<u8, Instant>,
}

impl Subscriptions {
    pub fn set(&self, name: OwnedUniqueName, rate: u8) {
        let mut state = self.state.lock().unwrap();
        let old = if rate == 0 {
            state.owners.remove(&name)
        } else {
            state.owners.insert(name, rate)
        };
        if old.unwrap_or(0) == rate {
            return;
        }
        if let Some(old) = old
            && !state.owners.values().any(|&other| other == old)
        {
            state.deadlines.remove(&old);
        }
        if rate != 0 {
            state.deadlines.entry(rate).or_insert_with(Instant::now);
        }
        self.changed.notify_one();
    }

    fn wait_for_rates(&self) -> Vec<u8> {
        let mut state = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let mut due = Vec::new();
            for (&rate, deadline) in &mut state.deadlines {
                if *deadline <= now {
                    due.push(rate);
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
        loop {
            let rates = subscriptions.wait_for_rates();
            let frame = serde_json::to_string(&*peaks.lock().unwrap()).expect("Finite peaks");
            for rate in rates {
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
        subscriptions.set(first.clone(), 12);
        assert_eq!(subscriptions.wait_for_rates(), [12]);
        let deadline = subscriptions.state.lock().unwrap().deadlines[&12];
        subscriptions.set(second.clone(), 12);
        subscriptions.set(first.clone(), 25);
        {
            let state = subscriptions.state.lock().unwrap();
            assert_eq!(state.deadlines[&12], deadline);
            assert_eq!(state.deadlines.len(), 2);
        }
        subscriptions.set(first, 0);
        assert_eq!(subscriptions.state.lock().unwrap().deadlines.len(), 1);
        subscriptions.set(second, 0);
        assert!(subscriptions.state.lock().unwrap().deadlines.is_empty());
    }
}
