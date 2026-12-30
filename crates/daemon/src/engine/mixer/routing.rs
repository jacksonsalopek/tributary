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
        #[serde(default)]
        native_pin: bool,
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

impl MixerNode {
    pub(in crate::engine) fn movable(&self) -> bool {
        self.routing.get().is_some_and(|c| c.movable)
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
            && node.movable()
            && !state.restore.contains_key(&id)
            && state.targets.get(&id).is_none_or(|(_, t)| t != SILENT_SINK)
    }

    // WirePlumber may move a stream with a static target if that target
    // happens to be the former default. Keep the matching, observed link
    // pinned during our switch. Never supersede another client's metadata.
    pub(in crate::engine) fn preserve_explicit_targets(&self, graph: &Graph) {
        let Some(active) = self.state.borrow().default_output.clone() else {
            return;
        };
        let linked = graph.stream_outputs();
        for (&id, node) in &graph.streams {
            if !node.routing.get().is_some_and(|caps| caps.pinned)
                || !self.can_route(id, node)
                || !linked.get(&id).is_some_and(|links| {
                    links.outputs.contains(&active)
                        || tributary_sdk::mixer::virtual_output_id(&active)
                            .is_some_and(|id| links.virtual_links.contains(id))
                })
                || self.claim(id, graph).is_some()
                || self.state.borrow().targets.contains_key(&id)
                || self
                    .state
                    .borrow()
                    .legacy_targets
                    .get(&id)
                    .is_some_and(|key| key != "-1")
            {
                continue;
            }
            if graph.targets_output(id, &active) {
                self.set_claim(
                    graph,
                    id,
                    Some(Change::Routed {
                        output: active.clone(),
                        previous: None,
                        manual: false,
                        native_pin: true,
                    }),
                );
                self.set_target(id, Some(("Spa:String".into(), active.clone())));
            }
        }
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
                native_pin: false,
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
                Some(Change::Routed {
                    output,
                    manual,
                    native_pin,
                    ..
                }) => {
                    if target.as_ref().is_none_or(|(_, t)| *t != output) {
                        self.set_claim(
                            graph,
                            id,
                            policy.map(|p| Change::External { policy: p.clone() }),
                        );
                    } else if native_pin {
                        if !pinned || !graph.targets_output(id, &output) {
                            self.release_output(graph, id);
                        }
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
                        && !self.state.borrow().legacy_targets.contains_key(&id)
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
    fn targets_output(&self, id: u32, output: &str) -> bool {
        let Some(output_id) = self.node(output).filter(|o| self.mixer_output(*o)) else {
            return false;
        };
        let props = &self.nodes[&id];
        let target = prop(props, "target.object");
        let legacy = prop(props, "node.target");
        if !target.is_empty() && target != "-1" {
            target == output || target == prop(&self.nodes[&output_id], "object.serial")
        } else {
            legacy == output || legacy.parse::<u32>().ok() == Some(output_id)
        }
    }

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
                if let Some(mix) = tributary_sdk::mixer::virtual_output_id(name) {
                    path.virtual_links.insert(mix.into());
                } else {
                    path.outputs.insert((*name).into());
                }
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
