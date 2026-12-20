//! Observe running capture nodes. No sample taps or audio data are needed.
use super::{Graph, prop};
use pipewire as pw;
use std::{cell::Cell, collections::BTreeSet, rc::Rc};
use tributary_sdk::mixer::{CaptureKind, CaptureLink};

pub(super) struct CaptureNode {
    _listener: pw::node::NodeListener,
    _node: pw::node::Node,
    running: Rc<Cell<bool>>,
}

impl CaptureNode {
    pub(super) fn new(node: pw::node::Node, dirty: Rc<super::mixer::ControlChanges>) -> Self {
        let running = Rc::new(Cell::new(false));
        let active = running.clone();
        let listener = node
            .add_listener_local()
            .info(move |info| {
                if info.change_mask().contains(pw::node::NodeChangeMask::STATE) {
                    let now = matches!(info.state(), pw::node::NodeState::Running);
                    if active.replace(now) != now {
                        dirty.mark();
                    }
                }
            })
            .register();
        Self {
            _listener: listener,
            _node: node,
            running,
        }
    }
}

impl Graph {
    pub(super) fn capture_links(&self) -> Vec<CaptureLink> {
        if self.captures.is_empty() {
            return vec![];
        }
        // Collapse parallel channel links, keeping separate streams and sources.
        let mut seen = BTreeSet::new();
        let mut links: Vec<_> = self
            .linked_nodes()
            .filter_map(|(source, stream)| {
                if !self.captures.get(&stream)?.running.get() || !seen.insert((stream, source)) {
                    return None;
                }
                let client = self.nodes.get(&stream)?;
                let from = self.nodes.get(&source)?;
                let key = prop(from, "node.name");
                let kind = match prop(from, "media.class") {
                    "Audio/Source" if from.contains_key("device.id") => CaptureKind::Input,
                    "Audio/Source" | "Audio/Source/Virtual" => CaptureKind::Virtual,
                    "Audio/Sink" | "Audio/Sink/Virtual" | "Stream/Output/Audio" => {
                        CaptureKind::System
                    }
                    _ => CaptureKind::Unknown,
                };
                let name = [
                    "application.name",
                    "application.id",
                    "application.process.binary",
                ]
                .into_iter()
                .map(|p| self.app_property(client, p))
                .find(|s| !s.is_empty());
                Some(CaptureLink {
                    application: name.map(str::to_owned),
                    source: key.to_owned(),
                    name: super::mixer::display_name(from, key).into(),
                    kind,
                })
            })
            .collect();
        links.sort_by(|a, b| (&a.application, &a.source).cmp(&(&b.application, &b.source)));
        links
    }
}
