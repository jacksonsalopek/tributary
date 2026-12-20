use super::{Graph, Metadata, MixerNode};
use crate::engine::{SILENT_SINK, prop};
use anyhow::{Context, Result, ensure};
use pipewire::spa::utils::dict::DictRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(in crate::engine) const CLAIM_KEY: &str = "tributary.playback.route";
#[derive(Default)]
pub(super) struct Destinations {
    pub outputs: BTreeSet<String>,
    pub virtual_links: BTreeSet<String>,
    pub capture_muted: bool,
}

type NativeTarget = (String, String);

// Keep the value we replaced on the node's metadata so a daemon restart can
// still release precisely its own change. A later desktop move takes ownership.
#[derive(Clone, Deserialize, Serialize)]
pub(in crate::engine) struct Claim {
    serial: String,
    change: Change,
}

#[derive(Clone, Deserialize, Serialize)]
enum Change {
    Routed {
        output: String,
        previous: Option<NativeTarget>,
        manual: bool,
    },
    External {
        policy: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Capabilities {
    movable: bool,
    pinned: bool,
}

impl Capabilities {
    pub(super) fn from_props(props: &DictRef) -> Self {
        Self {
            movable: !["node.dont-move", "node.dont-reconnect"]
                .iter()
                .any(|key| matches!(props.get(key), Some("true" | "1")))
                && !matches!(props.get("node.autoconnect"), Some("false" | "0")),
            pinned: ["target.object", "node.target"]
                .iter()
                .any(|k| props.get(k).is_some_and(|v| !v.is_empty() && v != "-1")),
        }
    }
}

impl Metadata {
    fn claim(&self, id: u32, graph: &Graph) -> Option<Change> {
        let state = self.state.borrow();
        let claim = state.claims.get(&id)?;
        (claim.serial == prop(graph.nodes.get(&id)?, "object.serial")).then(|| claim.change.clone())
    }

    fn set_claim(&self, graph: &Graph, id: u32, change: Option<Change>) {
        let mut state = self.state.borrow_mut();
        if let Some(change) = change {
            let claim = Claim {
                serial: prop(&graph.nodes[&id], "object.serial").into(),
                change,
            };
            let value =
                serde_json::to_string(&claim).expect("route contains only strings and booleans");
            self.proxy
                .set_property(id, CLAIM_KEY, Some("Spa:String:JSON"), Some(&value));
            state.claims.insert(id, claim);
        } else {
            self.proxy.set_property(id, CLAIM_KEY, None, None);
            state.claims.remove(&id);
        }
    }

    fn set_target(&self, id: u32, target: Option<NativeTarget>) {
        self.proxy.set_property(
            id,
            "target.object",
            target.as_ref().map(|v| v.0.as_str()),
            target.as_ref().map(|v| v.1.as_str()),
        );
        let mut state = self.state.borrow_mut();
        if let Some(target) = target {
            state.targets.insert(id, target);
        } else {
            state.targets.remove(&id);
        }
    }

    pub(super) fn manual_output(&self, id: u32, graph: &Graph) -> Option<String> {
        match self.claim(id, graph)? {
            Change::Routed {
                output,
                manual: true,
                ..
            } => Some(output),
            _ => None,
        }
    }

    pub(super) fn can_route(&self, id: u32, node: &MixerNode) -> bool {
        let state = self.state.borrow();
        self.writable
            && node.routing.get().is_some_and(|c| c.movable)
            && !state.restore.contains_key(&id)
            && state.targets.get(&id).is_none_or(|(_, t)| t != SILENT_SINK)
    }

    fn take_output(&self, graph: &Graph, id: u32, output: &str, manual: bool) {
        let target = self.state.borrow().targets.get(&id).cloned();
        let previous = match self.claim(id, graph) {
            Some(Change::Routed {
                output: old,
                previous,
                ..
            }) if target.as_ref().is_some_and(|(_, t)| *t == old) => previous,
            _ => target,
        };
        self.set_claim(
            graph,
            id,
            Some(Change::Routed {
                output: output.into(),
                previous,
                manual,
            }),
        );
        self.set_target(id, Some(("Spa:String".into(), output.into())));
    }

    fn release_output(&self, graph: &Graph, id: u32) {
        if let Some(Change::Routed {
            output, previous, ..
        }) = self.claim(id, graph)
            && self
                .state
                .borrow()
                .targets
                .get(&id)
                .is_some_and(|(_, t)| *t == output)
        {
            self.set_target(id, previous);
        }
        self.set_claim(graph, id, None);
    }

    pub(in crate::engine) fn release_outputs(&self, graph: &Graph) {
        for id in graph.streams.keys() {
            if matches!(self.claim(*id, graph), Some(Change::Routed { .. })) {
                self.release_output(graph, *id);
            }
        }
    }

    pub(super) fn route_stream(&self, graph: &Graph, key: &str, output: &str) -> Result<()> {
        let (&id, stream) = graph
            .streams
            .iter()
            .find(|(_, s)| s.key == key)
            .context("This playback stream has ended")?;
        ensure!(
            self.can_route(id, stream),
            "This stream's route is locked or reserved for capture"
        );
        if output.is_empty() {
            if self.claim(id, graph).is_some() {
                self.release_output(graph, id);
            }
        } else {
            ensure!(
                graph.node(output).is_some_and(|o| graph.mixer_output(o)),
                "Playback output is unavailable"
            );
            self.take_output(graph, id, output, true);
        }
        Ok(())
    }

    pub(in crate::engine) fn reconcile_app_outputs(
        &self,
        graph: &Graph,
        policies: &BTreeMap<String, String>,
        capturing: &HashSet<u32>,
    ) {
        if !self.writable || (policies.is_empty() && self.state.borrow().claims.is_empty()) {
            return;
        }
        for (&id, stream) in &graph.streams {
            if capturing.contains(&id) || !self.can_route(id, stream) {
                continue;
            }
            let Some(props) = graph.nodes.get(&id) else {
                continue;
            };
            let policy = policies.get(&graph.app_key(props));
            let target = self.state.borrow().targets.get(&id).cloned();
            let pinned = stream.routing.get().is_some_and(|c| c.pinned);
            match self.claim(id, graph) {
                Some(Change::Routed { output, manual, .. }) => {
                    if target.as_ref().is_none_or(|(_, t)| *t != output) {
                        self.set_claim(
                            graph,
                            id,
                            policy.map(|p| Change::External { policy: p.clone() }),
                        );
                    } else if !manual && pinned {
                        self.release_output(graph, id);
                    } else if !manual
                        && let Some(next) = policy
                        && *next != output
                        && graph.node(next).is_some_and(|o| graph.mixer_output(o))
                    {
                        self.take_output(graph, id, next, false);
                    } else if !graph.node(&output).is_some_and(|o| graph.mixer_output(o))
                        || (!manual && policy != Some(&output))
                    {
                        self.release_output(graph, id);
                    }
                }
                Some(Change::External { policy: previous }) => {
                    if policy != Some(&previous) {
                        self.set_claim(graph, id, None);
                    }
                }
                None => {
                    if let Some(output) = policy
                        && target.is_none()
                        && !self.state.borrow().legacy_targets.contains(&id)
                        && !pinned
                        && graph.node(output).is_some_and(|o| graph.mixer_output(o))
                    {
                        self.take_output(graph, id, output, false);
                    }
                }
            }
        }
    }
}

impl Graph {
    pub(super) fn stream_outputs(&self) -> HashMap<u32, Destinations> {
        let mut destinations = HashMap::new();
        let mut sinks = HashMap::new();
        for (id, props) in &self.nodes {
            if self.mixer_output(*id) {
                let output = prop(props, "node.name");
                sinks.insert(*id, output);
                if let Some(filter) = self.node(&crate::engine::equalizer::input_name(output)) {
                    sinks.insert(filter, output);
                }
            }
        }
        let silent = self.node(SILENT_SINK);
        for (source, sink) in self.linked_nodes() {
            if !self.streams.contains_key(&source) {
                continue;
            }
            let path = destinations
                .entry(source)
                .or_insert_with(Destinations::default);
            if let Some(name) = sinks.get(&sink) {
                path.outputs.insert((*name).into());
            } else if Some(sink) == silent {
                path.capture_muted = true;
            } else if let Some(props) = self.nodes.get(&sink)
                && let Some(name) = prop(props, "node.name").strip_prefix("tributary.")
            {
                if let Some(id) = name.strip_suffix(".sink") {
                    path.virtual_links.insert(id.into());
                } else if let Some((device, route)) = name.split_once(".route.") {
                    path.virtual_links
                        .insert(tributary_sdk::metering::route_key(device, route));
                }
            }
        }
        destinations
    }
}
