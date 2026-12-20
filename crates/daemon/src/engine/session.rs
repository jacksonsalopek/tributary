//! Follow WirePlumber's live session settings without storing another copy
//! in Tributary's configuration or reapplying changes made by other clients.
use super::mixer::ControlChanges;
use anyhow::{Result, ensure};
use pipewire::metadata::{Metadata, MetadataListener};
use std::{cell::Cell, rc::Rc};

const PAUSE: &str = "linking.pause-playback";

pub(super) struct SessionSettings {
    pub id: u32,
    writable: bool,
    pause: Rc<Cell<Option<bool>>>,
    _listener: MetadataListener,
    proxy: Metadata,
}

impl SessionSettings {
    pub fn new(id: u32, proxy: Metadata, writable: bool, changes: Rc<ControlChanges>) -> Self {
        let pause = Rc::new(Cell::new(None));
        let current = pause.clone();
        let listener = proxy
            .add_listener_local()
            .property(move |subject, key, kind, value| {
                if subject == 0 && (key.is_none() || key == Some(PAUSE)) {
                    let next = match (key, kind, value) {
                        (Some(PAUSE), Some("Spa:String:JSON"), Some(v)) => v.parse::<bool>().ok(),
                        _ => None,
                    };
                    if current.replace(next) != next {
                        changes.mark();
                    }
                }
                0
            })
            .register();
        Self {
            id,
            writable,
            pause,
            _listener: listener,
            proxy,
        }
    }

    pub fn pause_on_unplug(&self) -> Option<bool> {
        self.pause.get()
    }

    pub fn can_set_pause(&self) -> bool {
        self.writable && self.pause.get().is_some()
    }

    pub fn set_pause(&self, enabled: bool) -> Result<()> {
        ensure!(
            self.can_set_pause(),
            "Pause on unplug is unavailable or read-only"
        );
        let value = if enabled { "true" } else { "false" };
        self.proxy
            .set_property(0, PAUSE, Some("Spa:String:JSON"), Some(value));
        Ok(())
    }
}
