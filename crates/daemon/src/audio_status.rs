//! A single immutable publication for the mixer and routing graph. A slow bus
//! reader must never hold up PipeWire or enqueue a history of obsolete states.
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use tributary_sdk::{PATH, Status};

#[derive(Clone)]
pub(crate) struct AudioStatus {
    current: Arc<Mutex<Arc<Status>>>,
    changed: mpsc::SyncSender<()>,
}

impl AudioStatus {
    pub fn new() -> (Self, mpsc::Receiver<()>) {
        let (changed, receiver) = mpsc::sync_channel(1);
        (
            Self {
                current: Default::default(),
                changed,
            },
            receiver,
        )
    }

    pub fn read(&self) -> Arc<Status> {
        self.current.lock().unwrap().clone()
    }

    // The PipeWire control loop is the only writer.
    pub fn publish(&self, next: Status) {
        if *self.read() != next {
            *self.current.lock().unwrap() = Arc::new(next);
            let _ = self.changed.try_send(());
        }
    }

    pub fn update(&self, edit: impl FnOnce(&mut Status) -> bool) {
        let mut current = self.current.lock().unwrap();
        if edit(Arc::make_mut(&mut current)) {
            let _ = self.changed.try_send(());
        }
    }
}

pub(crate) fn notify(connection: zbus::blocking::Connection, changes: mpsc::Receiver<()>) {
    thread::spawn(move || {
        while changes.recv().is_ok() {
            if let Err(error) = connection.emit_signal(
                None::<&str>,
                PATH,
                "audio.fluid.Tributary1",
                "AudioStatusChanged",
                &(),
            ) {
                eprintln!("Sending audio status change: {error}");
            }
            thread::sleep(Duration::from_millis(16));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_subscribers_get_one_wakeup_for_the_newest_status() {
        let (status, changes) = AudioStatus::new();
        let old = status.read();
        for revision in 1..=100 {
            status.publish(Status {
                config_revision: Some(revision),
                ..Default::default()
            });
        }
        assert_eq!(old.config_revision, None);
        assert_eq!(changes.try_iter().count(), 1);
        assert_eq!(status.read().config_revision, Some(100));
        status.publish((*status.read()).clone());
        assert!(changes.try_recv().is_err());
    }
}
