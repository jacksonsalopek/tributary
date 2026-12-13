use crate::{gain::GainFilter, meter::Meter, peak_delivery::MeterFrames};
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, types::ObjectType};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tributary_sdk::{
    Endpoint, EndpointKind, Snapshot, Status,
    model::{AppProperty, Config, Controls, SourceKind, Wire},
};

type Shared<T> = Arc<Mutex<T>>;
type Properties = HashMap<String, String>;
type Connection = (u32, u32);
const SILENT_SINK: &str = "tributary.internal.capture-mute";

// Keep the original WirePlumber target on the stream, so reconnection or a
// daemon restart can still restore its exact type and value.
const RESTORE_TARGET: &str = "tributary.capture-mute.restore-target";

#[derive(Default)]
struct MetadataState {
    targets: HashMap<u32, (String, String)>,
    restore: HashMap<u32, (String, String)>,
}

struct Metadata {
    _listener: pw::metadata::MetadataListener,
    proxy: pw::metadata::Metadata,
    state: Rc<RefCell<MetadataState>>,
}

impl Metadata {
    fn new(proxy: pw::metadata::Metadata, dirty: Rc<Cell<bool>>) -> Self {
        let state = Rc::new(RefCell::new(MetadataState::default()));
        let event_state = state.clone();
        let listener = proxy
            .add_listener_local()
            .property(move |id, key, kind, value| {
                let mut state = event_state.borrow_mut();
                match key {
                    Some("target.object") | Some(RESTORE_TARGET) => {
                        let entries = if key == Some(RESTORE_TARGET) {
                            &mut state.restore
                        } else {
                            &mut state.targets
                        };
                        if let Some(value) = value {
                            entries.insert(id, (kind.unwrap_or("Spa:String").into(), value.into()));
                        } else {
                            entries.remove(&id);
                        }
                    }
                    None => {
                        state.targets.remove(&id);
                        state.restore.remove(&id);
                    }
                    _ => return 0,
                }
                dirty.set(true);
                0
            })
            .register();
        Self {
            _listener: listener,
            proxy,
            state,
        }
    }

    fn redirect(&self, apps: &HashSet<u32>, graph: &Graph) -> Reconciled {
        let mut result = Reconciled::default();
        let state = self.state.borrow();
        for (&app, (_, target)) in &state.targets {
            if target == SILENT_SINK && !apps.contains(&app) && graph.nodes.contains_key(&app) {
                let previous = state.restore.get(&app);
                self.proxy.set_property(
                    app,
                    "target.object",
                    previous.map(|(kind, _)| kind.as_str()),
                    previous.map(|(_, value)| value.as_str()),
                );
                result.pending = true;
            }
        }
        for app in state.restore.keys() {
            if !apps.contains(app) && graph.nodes.contains_key(app) {
                self.proxy.set_property(*app, RESTORE_TARGET, None, None);
                result.pending = true;
            }
        }
        if apps.is_empty() || graph.node(SILENT_SINK).is_none() {
            return result;
        }
        let audible: HashSet<_> = graph
            .linked_nodes()
            .filter_map(|(app, sink)| {
                (apps.contains(&app) && graph.external_sink(sink)).then_some(app)
            })
            .collect();
        for app in audible {
            let Some(stream) = graph.nodes.get(&app) else {
                continue;
            };
            // WirePlumber gives target.object metadata precedence over an
            // explicit node target, a legacy target.node or the system default.
            // Leave those lower-priority selections in place for restoration.
            let previous = state.targets.get(&app);
            if previous.is_some_and(|(_, target)| target == SILENT_SINK)
                || prop(stream, "node.dont-move") == "true"
                || prop(stream, "node.dont-reconnect") == "true"
            {
                let name = graph.application(stream, AppProperty::Name);
                let label = if name.is_empty() {
                    "this application"
                } else {
                    name
                };
                result.warning = Some(format!(
                    "The audio session is keeping {label} connected to its playback output during capture."
                ));
                continue;
            }
            if let Some((kind, value)) = previous {
                self.proxy
                    .set_property(app, RESTORE_TARGET, Some(kind), Some(value));
            } else if state.restore.contains_key(&app) {
                self.proxy.set_property(app, RESTORE_TARGET, None, None);
            }
            self.proxy
                .set_property(app, "target.object", Some("Spa:String"), Some(SILENT_SINK));
            result.pending = true;
        }
        result
    }
}

#[derive(Default)]
struct Graph {
    nodes: BTreeMap<u32, Properties>,
    ports: BTreeMap<u32, Properties>,
    links: BTreeMap<u32, Properties>,
    clients: BTreeMap<u32, Properties>,
}

impl Graph {
    fn node(&self, name: &str) -> Option<u32> {
        self.nodes
            .iter()
            .find_map(|(&id, props)| (prop(props, "node.name") == name).then_some(id))
    }

    fn ports(&self, node: u32, direction: &str) -> Vec<u32> {
        let mut ports: Vec<_> = self
            .ports
            .iter()
            .filter_map(|(&id, props)| {
                (number(props, "node.id") == Some(node)
                    && prop(props, "port.direction") == direction)
                    .then_some((number(props, "port.id").unwrap_or(id), id))
            })
            .collect();
        ports.sort_unstable();
        ports.into_iter().map(|(_, id)| id).collect()
    }

    fn application<'a>(&'a self, props: &'a Properties, property: AppProperty) -> &'a str {
        self.app_property(props, property.key())
    }

    fn app_property<'a>(&'a self, props: &'a Properties, key: &str) -> &'a str {
        let value = prop(props, key);
        if !value.is_empty() {
            return value;
        }
        number(props, "client.id")
            .and_then(|id| self.clients.get(&id))
            .map_or("", |client| prop(client, key))
    }

    fn endpoints(&self) -> Vec<Endpoint> {
        let mut endpoints: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|(&id, props)| {
                let node = prop(props, "node.name");
                if node.starts_with("tributary.") || node.is_empty() {
                    return None;
                }
                let (kind, direction) = match prop(props, "media.class") {
                    "Audio/Source" if props.contains_key("device.id") => {
                        (EndpointKind::Input, "out")
                    }
                    "Audio/Sink" if props.contains_key("device.id") => (EndpointKind::Output, "in"),
                    "Stream/Output/Audio" => (EndpointKind::Application, "out"),
                    _ => return None,
                };
                let app_name = if kind == EndpointKind::Application {
                    self.application(props, AppProperty::Name)
                } else {
                    prop(props, "application.name")
                };
                let name = [
                    app_name,
                    prop(props, "node.description"),
                    prop(props, "node.nick"),
                    node,
                ]
                .into_iter()
                .find(|value| !value.is_empty())?;
                let (property, value) =
                    [AppProperty::Flatpak, AppProperty::Binary, AppProperty::Name]
                        .into_iter()
                        .find_map(|property| {
                            let value = self.application(props, property);
                            (!value.is_empty()).then(|| (Some(property), Some(value.to_owned())))
                        })
                        .unwrap_or_default();
                let ports = self.ports(id, direction);
                let channels = if ports.is_empty() {
                    number(props, "audio.channels").unwrap_or_default().min(64) as usize
                } else {
                    ports.len()
                };
                let channel_positions = ports
                    .iter()
                    .take(64)
                    .map(|port| prop(&self.ports[port], "audio.channel").to_owned())
                    .collect();
                let hint = |key| {
                    let value = self.app_property(props, key);
                    (kind == EndpointKind::Application && !value.is_empty())
                        .then(|| value.to_owned())
                };
                Some(Endpoint {
                    application_id: hint("application.id"),
                    icon_name: hint("application.icon-name"),
                    node: node.into(),
                    name: name.into(),
                    kind,
                    channels,
                    channel_positions,
                    property,
                    value,
                })
            })
            .collect();
        endpoints.sort_by(|a, b| a.name.cmp(&b.name));
        endpoints
    }

    fn linked_nodes(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.links.values().filter_map(|link| {
            Some((
                number(link, "link.output.node")?,
                number(link, "link.input.node")?,
            ))
        })
    }

    fn external_sink(&self, node: u32) -> bool {
        self.nodes.get(&node).is_some_and(|props| {
            prop(props, "media.class").starts_with("Audio/Sink")
                && !prop(props, "node.name").starts_with("tributary.")
        })
    }

    // Target metadata is restored before WirePlumber finishes moving the stream.
    // Removing its sink while the link still exists can pause the player via MPRIS.
    fn silent_sink_linked(&self) -> bool {
        self.node(SILENT_SINK)
            .is_some_and(|sink| self.linked_nodes().any(|(_, target)| target == sink))
    }

    fn node_for_port(&self, port: u32) -> Option<u32> {
        number(self.ports.get(&port)?, "node.id")
    }
}

fn would_cycle(source: u32, destination: u32, edges: &HashMap<u32, HashSet<u32>>) -> bool {
    let mut pending = vec![destination];
    let mut visited = HashSet::new();
    while let Some(node) = pending.pop() {
        if node == source {
            return true;
        }
        if visited.insert(node)
            && let Some(neighbors) = edges.get(&node)
        {
            pending.extend(neighbors);
        }
    }
    false
}

fn prop<'a>(props: &'a Properties, key: &str) -> &'a str {
    props.get(key).map_or("", String::as_str)
}

fn number(props: &Properties, key: &str) -> Option<u32> {
    prop(props, key).parse().ok()
}

#[derive(Clone, Debug, PartialEq)]
struct NodeSpec {
    class: &'static str,
    description: String,
    channels: usize,
}

enum NodeHandle {
    Endpoint { _proxy: pw::node::Node },
    Filter(GainFilter),
}

struct OwnedNode {
    handle: NodeHandle,
    spec: NodeSpec,
    gain: Option<f32>,
}

#[derive(Default)]
struct Router {
    nodes: HashMap<String, OwnedNode>,
    links: HashMap<Connection, pw::link::Link>,
    pending_links: HashSet<Connection>,
    link_sync: Option<pw::spa::utils::result::AsyncSeq>,
    meters: HashMap<String, Meter>,
    jack_meters: HashMap<String, Meter>,
    live_routes: BTreeSet<String>,
}

pub(crate) fn port_names(channels: usize) -> String {
    if channels == 2 {
        return "[ FL FR ]".into();
    }
    let positions: Vec<_> = (0..channels).map(|index| format!("AUX{index}")).collect();
    format!("[ {} ]", positions.join(" "))
}

fn create_node(core: &pw::core::Core, name: &str, spec: &NodeSpec) -> Result<pw::node::Node> {
    Ok(core.create_object(
        "adapter",
        &properties! {
            "factory.name" => "support.null-audio-sink",
            "node.name" => name,
            "node.description" => spec.description.as_str(),
            "media.class" => spec.class,
            "audio.channels" => spec.channels.to_string(),
            "audio.position" => port_names(spec.channels),
            "adapter.auto-port-config" => "{ mode = dsp monitor = true position = preserve }",
            "monitor.channel-volumes" => "true",
            "monitor.passthrough" => "true",
            "node.virtual" => "true",
            "priority.session" => if name == SILENT_SINK { "-10000" } else { "0" },
            "node.hidden" => if name == SILENT_SINK { "true" } else { "false" },
        },
    )?)
}

fn source_name(id: &str) -> String {
    format!("tributary.{id}.source")
}
fn sink_name(id: &str) -> String {
    format!("tributary.{id}.sink")
}
fn route_name(device: &str, route: &str) -> String {
    format!("tributary.{device}.route.{route}")
}

fn route_gain(controls: &Controls) -> f32 {
    if controls.mute { 0.0 } else { controls.gain }
}

fn patch<'a>(
    graph: &Graph,
    from: u32,
    to: u32,
    wires: &'a [Wire],
) -> impl Iterator<Item = Connection> + use<'a> {
    let outputs = graph.ports(from, "out");
    let inputs = graph.ports(to, "in");
    wires.iter().filter_map(move |wire| {
        Some((
            *outputs.get(usize::from(wire.from))?,
            *inputs.get(usize::from(wire.to))?,
        ))
    })
}

/// Request all mapped links and report whether PipeWire has connected any of them.
fn request_links(
    links: impl Iterator<Item = Connection>,
    desired: &mut HashSet<Connection>,
    existing: &HashSet<Connection>,
) -> bool {
    let mut connected = false;
    for link in links {
        desired.insert(link);
        connected |= existing.contains(&link);
    }
    connected
}

struct MeterPlan {
    width: usize,
    sources: Vec<u32>,
    wires: Vec<Wire>,
    vu_gain: Option<f32>,
}

impl MeterPlan {
    fn direct(source: Option<u32>, width: usize) -> Self {
        Self {
            width,
            sources: source.into_iter().collect(),
            wires: tributary_sdk::model::identity(width),
            vu_gain: Some(1.),
        }
    }
}

fn attach_meters(
    core: &pw::core::CoreRc,
    graph: &Graph,
    plans: HashMap<String, MeterPlan>,
    meters: &mut HashMap<String, Meter>,
    bank: &str,
    desired: &mut HashSet<Connection>,
) -> Result<()> {
    meters.retain(|id, meter| {
        plans
            .get(id)
            .is_some_and(|plan| plan.width == meter.channels())
    });
    for (id, plan) in plans {
        let name = format!("tributary.{bank}.{}", id.replace('/', "."));
        let meter = match meters.entry(id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Meter::new(core, &name, plan.width)?)
            }
        };
        meter.vu_gain = plan.vu_gain;
        for from in plan.sources {
            desired.extend(patch(graph, from, meter.stream.node_id(), &plan.wires));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Reconciled {
    warning: Option<String>,
    // PipeWire object creation and metadata writes complete asynchronously.
    pending: bool,
}

impl Router {
    fn reconcile(
        &mut self,
        core: &pw::core::CoreRc,
        graph: &Graph,
        config: &Config,
        metadata: Option<&Metadata>,
    ) -> Result<Reconciled> {
        use tributary_sdk::model::identity;
        let mut pending = false;
        self.live_routes.clear();
        let mut wanted = HashMap::new();
        let mut desired = HashSet::new();
        let mut requested_meters = HashMap::new();
        let mut jack_plans = HashMap::new();
        let mut active_links = HashSet::new();
        let mut muted_apps = HashSet::new();
        let existing: HashSet<Connection> = graph
            .links
            .values()
            .filter_map(|props| {
                Some((
                    number(props, "link.output.port")?,
                    number(props, "link.input.port")?,
                ))
            })
            .collect();
        let mut prepare_capture_sink = false;
        for device in config.devices.iter().filter(|device| device.enabled) {
            let count = device.channels.len();
            let sink = sink_name(&device.id);
            let output = source_name(&device.id);
            wanted.insert(
                sink.clone(),
                (
                    NodeSpec {
                        class: "Audio/Sink",
                        description: device.name.clone(),
                        channels: count,
                    },
                    None,
                ),
            );
            wanted.insert(
                output.clone(),
                (
                    NodeSpec {
                        class: "Audio/Source/Virtual",
                        description: device.name.clone(),
                        channels: count,
                    },
                    None,
                ),
            );
            requested_meters.insert(
                device.id.clone(),
                MeterPlan::direct(graph.node(&output), count),
            );
            for source in device
                .sources
                .iter()
                .filter(|source| source.controls.enabled)
            {
                let name = route_name(&device.id, &source.id);
                let channels = source
                    .wires
                    .iter()
                    .map(|wire| usize::from(wire.to) + 1)
                    .max()
                    .unwrap_or(1)
                    .max(count);
                wanted.insert(
                    name.clone(),
                    (
                        NodeSpec {
                            class: "Audio/Filter",
                            description: source.name.clone(),
                            channels,
                        },
                        Some(route_gain(&source.controls)),
                    ),
                );
                let inputs: Vec<_> = match &source.kind {
                    SourceKind::PassThru => graph.node(&sink).into_iter().collect(),
                    SourceKind::Device { device } => {
                        graph.node(&source_name(device)).into_iter().collect()
                    }
                    SourceKind::Hardware { node } => graph
                        .node(node)
                        .filter(|id| {
                            let props = &graph.nodes[id];
                            prop(props, "media.class") == "Audio/Source"
                                && props.contains_key("device.id")
                        })
                        .into_iter()
                        .collect(),
                    SourceKind::Application {
                        property, value, ..
                    } => graph
                        .nodes
                        .iter()
                        .filter_map(|(&id, props)| {
                            (prop(props, "media.class") == "Stream/Output/Audio"
                                && graph.application(props, *property) == value)
                                .then_some(id)
                        })
                        .collect(),
                };
                let capture_mute = !source.wires.is_empty()
                    && matches!(
                        source.kind,
                        SourceKind::Application {
                            mute_when_capturing: true,
                            ..
                        }
                    );
                prepare_capture_sink |= capture_mute && !inputs.is_empty();
                let (Some(route), Some(destination)) = (graph.node(&name), graph.node(&output))
                else {
                    continue;
                };
                let key = tributary_sdk::metering::route_key(&device.id, &source.id);
                let width = inputs
                    .iter()
                    .map(|&input| graph.ports(input, "out").len())
                    .max()
                    .unwrap_or(0)
                    .min(64);
                let mut legacy = MeterPlan::direct(Some(route), count);
                if width != count || source.wires != legacy.wires {
                    legacy.vu_gain = None;
                    if width > 0 {
                        jack_plans.insert(
                            key.clone(),
                            MeterPlan {
                                width,
                                sources: inputs.clone(),
                                wires: identity(width),
                                vu_gain: Some(route_gain(&source.controls)),
                            },
                        );
                    }
                }
                requested_meters.insert(key, legacy);
                let device_connected = request_links(
                    patch(graph, route, destination, &identity(count)),
                    &mut desired,
                    &existing,
                );
                let mut connected = false;
                for input in inputs {
                    let source_connected = request_links(
                        patch(graph, input, route, &source.wires),
                        &mut desired,
                        &existing,
                    );
                    connected |= source_connected;
                    if capture_mute && device_connected && source_connected {
                        muted_apps.insert(input);
                    }
                }
                if device_connected && connected {
                    self.live_routes
                        .insert(tributary_sdk::metering::route_key(&device.id, &source.id));
                }
            }
            for monitor in device
                .monitors
                .iter()
                .filter(|monitor| monitor.controls.enabled)
            {
                let name = route_name(&device.id, &monitor.id);
                wanted.insert(
                    name.clone(),
                    (
                        NodeSpec {
                            class: "Audio/Filter",
                            description: monitor.name.clone(),
                            channels: count,
                        },
                        Some(route_gain(&monitor.controls)),
                    ),
                );
                let key = tributary_sdk::metering::route_key(&device.id, &monitor.id);
                let mut legacy = MeterPlan::direct(graph.node(&name), count);
                legacy.vu_gain = None;
                requested_meters.insert(key.clone(), legacy);
                let (Some(from), Some(route), Some(to)) = (
                    graph.node(&output),
                    graph.node(&name),
                    graph.node(&monitor.node),
                ) else {
                    continue;
                };
                let props = &graph.nodes[&to];
                if prop(props, "media.class") != "Audio/Sink" || !props.contains_key("device.id") {
                    continue;
                }
                let mix_connected = request_links(
                    patch(graph, from, route, &identity(count)),
                    &mut desired,
                    &existing,
                );
                let output_connected = request_links(
                    patch(graph, route, to, &monitor.wires),
                    &mut active_links,
                    &existing,
                );
                if mix_connected && output_connected {
                    self.live_routes.insert(key.clone());
                }
                let width = graph.ports(to, "in").len().min(64);
                if width == count && monitor.wires == identity(count) {
                    requested_meters.get_mut(&key).unwrap().vu_gain = Some(1.);
                } else if width > 0 {
                    // Let PipeWire sum the actual waveforms addressed to each monitor jack.
                    jack_plans.insert(
                        key,
                        MeterPlan {
                            width,
                            sources: vec![route],
                            wires: monitor.wires.clone(),
                            vu_gain: Some(1.),
                        },
                    );
                }
            }
        }
        let mut warning = None;
        if let Some(metadata) = metadata {
            let redirect = metadata.redirect(&muted_apps, graph);
            warning = redirect.warning;
            pending |= redirect.pending;
            if prepare_capture_sink
                || graph.silent_sink_linked()
                || (redirect.pending && self.nodes.contains_key(SILENT_SINK))
            {
                wanted.insert(
                    SILENT_SINK.into(),
                    (
                        NodeSpec {
                            class: "Audio/Sink",
                            description: "Tributary Capture Mute".into(),
                            channels: 2,
                        },
                        None,
                    ),
                );
            }
        } else if !muted_apps.is_empty() {
            warning = Some(
                "Capture mute requires a session manager that supports stream routing.".into(),
            );
        }
        attach_meters(
            core,
            graph,
            requested_meters,
            &mut self.meters,
            "meter",
            &mut desired,
        )?;
        attach_meters(
            core,
            graph,
            jack_plans,
            &mut self.jack_meters,
            "jack-meter",
            &mut desired,
        )?;
        desired.extend(active_links.iter().copied());
        let mut removed = HashSet::new();
        self.nodes.retain(|name, node| {
            let keep = wanted.get(name).is_some_and(|(spec, _)| spec == &node.spec);
            if !keep {
                removed.extend(graph.node(name));
            }
            keep
        });
        desired.retain(|&(from, to)| {
            ![from, to]
                .into_iter()
                .filter_map(|port| graph.node_for_port(port))
                .any(|node| removed.contains(&node))
        });
        for (name, (spec, gain)) in wanted {
            if removed.iter().any(|&id| graph.node(&name) == Some(id)) {
                continue;
            }
            match self.nodes.entry(name) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let handle = match gain {
                        Some(gain) => NodeHandle::Filter(GainFilter::new(
                            core,
                            entry.key(),
                            spec.channels,
                            gain,
                        )?),
                        None => NodeHandle::Endpoint {
                            _proxy: create_node(core, entry.key(), &spec)?,
                        },
                    };
                    entry.insert(OwnedNode { handle, spec, gain });
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let node = entry.get_mut();
                    if node.gain != gain {
                        if let (NodeHandle::Filter(filter), Some(gain)) = (&node.handle, gain) {
                            filter.set(gain);
                        }
                        node.gain = gain;
                    }
                }
            }
        }
        self.pending_links
            .retain(|key| desired.contains(key) && !existing.contains(key));
        self.links.retain(|key, _| {
            desired.contains(key) && (existing.contains(key) || self.pending_links.contains(key))
        });
        // All channels between a pair of nodes have the same feedback risk.
        // Include edges still awaiting a registry announcement.
        let mut edges: HashMap<u32, HashSet<u32>> = HashMap::new();
        for props in graph.links.values() {
            if let (Some(from), Some(to)) = (
                number(props, "link.output.node"),
                number(props, "link.input.node"),
            ) {
                edges.entry(from).or_default().insert(to);
            }
        }
        for &(from, to) in self.links.keys() {
            if let (Some(from), Some(to)) = (graph.node_for_port(from), graph.node_for_port(to)) {
                edges.entry(from).or_default().insert(to);
            }
        }
        let mut desired: Vec<_> = desired.into_iter().collect();
        desired.sort_unstable();
        let mut created_links = false;
        for key @ (output, input) in desired {
            if existing.contains(&key) || self.links.contains_key(&key) {
                continue;
            }
            let (Some(from), Some(to)) = (graph.node_for_port(output), graph.node_for_port(input))
            else {
                continue;
            };
            if would_cycle(from, to, &edges) {
                warning =
                    Some("A connection was blocked because it would create audio feedback.".into());
                continue;
            }
            let link = core.create_object(
                "link-factory",
                &properties! {
                    "link.output.port" => output.to_string(),
                    "link.input.port" => input.to_string(),
                    "link.output.node" => from.to_string(),
                    "link.input.node" => to.to_string(),
                    "link.passive" => if active_links.contains(&key) { "false" } else { "true" },
                },
            )?;
            edges.entry(from).or_default().insert(to);
            self.pending_links.insert(key);
            self.links.insert(key, link);
            created_links = true;
        }
        if created_links || (self.link_sync.is_none() && !self.pending_links.is_empty()) {
            // Registry notifications for this batch may span several graph ticks.
            // Only a server acknowledgement settles creations we haven't seen yet.
            self.link_sync = Some(core.sync(0)?);
        }
        pending |= !self.pending_links.is_empty();
        Ok(Reconciled { warning, pending })
    }
}

fn channel_buffer<'a>(frame: &'a mut tributary_sdk::Peaks, key: &str) -> &'a mut Vec<f32> {
    if !frame.contains_key(key) {
        frame.insert(key.to_owned(), Vec::new());
    }
    frame.get_mut(key).unwrap()
}

static STOPPING: AtomicBool = AtomicBool::new(false);

pub fn run(
    snapshot: Shared<Snapshot>,
    status: Shared<Status>,
    peaks: Shared<MeterFrames>,
) -> Result<()> {
    // D-Bus and audio worker threads may receive process-directed signals.
    // SAFETY: the handler performs only a lock-free atomic store.
    for signal in [pw::loop_::Signal::TERM, pw::loop_::Signal::INT] {
        unsafe {
            signal_hook_registry::register(signal.as_raw(), || {
                STOPPING.store(true, Ordering::Relaxed)
            })?
        };
    }
    pw::init();
    while !STOPPING.load(Ordering::Relaxed) {
        let error = match session(snapshot.clone(), status.clone(), peaks.clone()) {
            Ok(()) => return Ok(()),
            Err(error) => Some(error.to_string()),
        };
        *status.lock().unwrap() = Status {
            error,
            ..Status::default()
        };
        *peaks.lock().unwrap() = MeterFrames::default();
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn session(
    snapshot: Shared<Snapshot>,
    status: Shared<Status>,
    peaks: Shared<MeterFrames>,
) -> Result<()> {
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let registry_weak = registry.downgrade();
    let metadata = Rc::new(RefCell::new(None::<(u32, Metadata)>));
    let metadata_add = metadata.clone();
    let metadata_remove = metadata.clone();
    let graph = Rc::new(RefCell::new(Graph::default()));
    let dirty = Rc::new(Cell::new(true));
    let dirty_add = dirty.clone();
    let dirty_remove = dirty.clone();
    let add = graph.clone();
    let remove = graph.clone();
    let _registry = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else { return };
            if global.type_ == ObjectType::Metadata && props.get("metadata.name") == Some("default")
            {
                if let Some(registry) = registry_weak.upgrade()
                    && let Ok(proxy) = registry.bind(global)
                {
                    metadata_add
                        .replace(Some((global.id, Metadata::new(proxy, dirty_add.clone()))));
                    dirty_add.set(true);
                }
                return;
            }
            let mut graph = add.borrow_mut();
            let map = match global.type_ {
                ObjectType::Node => &mut graph.nodes,
                ObjectType::Port => &mut graph.ports,
                ObjectType::Link => &mut graph.links,
                ObjectType::Client => &mut graph.clients,
                _ => return,
            };
            dirty_add.set(true);
            map.insert(
                global.id,
                props
                    .iter()
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect(),
            );
        })
        .global_remove(move |id| {
            if metadata_remove
                .borrow()
                .as_ref()
                .is_some_and(|(metadata_id, _)| *metadata_id == id)
            {
                metadata_remove.replace(None);
                dirty_remove.set(true);
            }
            let mut graph = remove.borrow_mut();
            // Registry global IDs are unique across object types.
            if graph.nodes.remove(&id).is_some()
                || graph.ports.remove(&id).is_some()
                || graph.links.remove(&id).is_some()
                || graph.clients.remove(&id).is_some()
            {
                dirty_remove.set(true);
            }
        })
        .register();
    let router = Rc::new(RefCell::new(Router::default()));
    let synced_router = router.clone();
    let quit = mainloop.clone();
    let shutdown_sync = Rc::new(Cell::new(None));
    let shutdown_started = Cell::new(None::<Instant>);
    let requested_sync = shutdown_sync.clone();
    let synced_loop = mainloop.clone();
    let _core_events = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE {
                let mut router = synced_router.borrow_mut();
                if router.link_sync == Some(seq) {
                    router.link_sync = None;
                    router.pending_links.clear();
                }
                if requested_sync.get() == Some(seq) {
                    synced_loop.quit();
                }
            }
        })
        .error(move |id, _, result, message| {
            eprintln!("PipeWire {id} ({result}): {message}");
            if id == pw::core::PW_ID_CORE && result == -32 {
                quit.quit();
            }
        })
        .register();
    let meter_router = router.clone();
    let poll_interval = Duration::from_millis(200);
    let reconcile = {
        let dirty = dirty.clone();
        let retry = Cell::new(false);
        let core = core.clone();
        let cached = RefCell::new(None::<Snapshot>);
        let mainloop = mainloop.clone();
        move || {
            if STOPPING.load(Ordering::Relaxed) {
                let now = Instant::now();
                let started = shutdown_started.get().unwrap_or(now);
                shutdown_started.set(Some(started));
                // A session manager can vanish while stopping. Bound the wait for
                // its link changes and for the final PipeWire server round trip.
                if now.duration_since(started) >= Duration::from_secs(2) {
                    mainloop.quit();
                } else if shutdown_sync.get().is_none() {
                    let graph = graph.borrow();
                    if let Some((_, metadata)) = metadata.borrow().as_ref() {
                        let restore = metadata.redirect(&HashSet::new(), &graph);
                        if restore.pending || graph.silent_sink_linked() {
                            return;
                        }
                    }
                    if let Ok(seq) = core.sync(0) {
                        shutdown_sync.set(Some(seq));
                    } else {
                        mainloop.quit();
                    }
                }
                return;
            }
            let mut cached = cached.borrow_mut();
            {
                let Ok(latest) = snapshot.try_lock() else {
                    return;
                };
                let changed = cached
                    .as_ref()
                    .is_none_or(|old| old.revision != latest.revision);
                if !changed && !dirty.get() && !retry.get() {
                    return;
                }
                if changed {
                    *cached = Some(latest.clone());
                }
            }
            dirty.set(false);
            let graph = graph.borrow();
            let result = router.borrow_mut().reconcile(
                &core,
                &graph,
                &cached.as_ref().unwrap().config,
                metadata.borrow().as_ref().map(|(_, metadata)| metadata),
            );
            let warning = match result {
                Ok(result) => {
                    retry.set(result.pending);
                    result.warning
                }
                Err(error) => {
                    retry.set(true);
                    Some(error.to_string())
                }
            };
            *status.lock().unwrap() = Status {
                connected: true,
                endpoints: graph.endpoints(),
                live_routes: router.borrow().live_routes.clone(),
                error: warning,
                meter_block_ns: Default::default(),
            };
        }
    };
    let last_poll = Cell::new(Instant::now());
    let meter_rate = tributary_sdk::metering::METER_INTERVAL;
    let next_peaks = RefCell::new(MeterFrames::default());
    let meter_timer = mainloop.loop_().add_timer(move |_| {
        // Coalesce PipeWire registry bursts on an existing tick. Without a graph
        // change, config polling and retrying pending operations keep their slower cadence.
        let now = Instant::now();
        if dirty.get() || now.duration_since(last_poll.get()) >= poll_interval {
            last_poll.set(now);
            reconcile();
        }
        let router = meter_router.borrow();
        let mut next = next_peaks.borrow_mut();
        next.peaks.retain(|id, _| router.meters.contains_key(id));
        next.taps.retain(|id, _| {
            router.meters.get(id).is_some_and(|m| m.vu_gain.is_some())
                || router.jack_meters.contains_key(id)
        });
        for (id, meter) in &router.meters {
            meter.read_into(channel_buffer(&mut next.peaks, id));
        }
        for (id, meter) in router.meters.iter().chain(&router.jack_meters) {
            if let Some(gain) = meter.vu_gain {
                if let Some(tap) = next.taps.get_mut(id) {
                    *tap = meter.tap(gain);
                } else {
                    next.taps.insert(id.clone(), meter.tap(gain));
                }
            }
        }
        std::mem::swap(&mut *peaks.lock().unwrap(), &mut *next);
    });
    meter_timer
        .update_timer(Some(meter_rate), Some(meter_rate))
        .into_result()?;

    mainloop.run();
    if STOPPING.load(Ordering::Relaxed) {
        Ok(())
    } else {
        Err(anyhow!("PipeWire disconnected. Reconnecting…"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_requires_a_configured_link_on_this_stream() {
        let existing = HashSet::from([(11, 20), (31, 20)]);
        let mut desired = HashSet::new();
        // The app still has an obsolete or manually patched channel. Its new
        // mapping must actually connect before its normal output is silenced.
        assert!(!request_links(
            [(11, 21)].into_iter(),
            &mut desired,
            &existing
        ));
        assert!(!request_links(std::iter::empty(), &mut desired, &existing));
        assert!(request_links(
            [(30, 21), (31, 20)].into_iter(),
            &mut desired,
            &existing
        ));
        assert_eq!(desired, HashSet::from([(11, 21), (30, 21), (31, 20)]));
    }

    #[test]
    fn feedback_check_follows_branched_and_already_cyclic_graphs() {
        let edges = HashMap::from([
            (1, HashSet::from([2, 3])),
            (2, HashSet::from([4])),
            (3, HashSet::from([1])),
        ]);
        assert!(would_cycle(4, 1, &edges));
        assert!(would_cycle(4, 4, &edges));
        assert!(!would_cycle(5, 1, &edges));
        assert!(!would_cycle(1, 4, &edges));
    }

    #[test]
    fn stream_and_client_metadata_identify_application_artwork() {
        let mut graph = Graph::default();
        graph.nodes.insert(
            10,
            Properties::from([
                ("media.class".into(), "Stream/Output/Audio".into()),
                ("node.name".into(), "output-stream".into()),
                ("client.id".into(), "7".into()),
                ("application.icon-name".into(), "player".into()),
            ]),
        );
        graph.clients.insert(
            7,
            Properties::from([
                ("application.name".into(), "Player".into()),
                ("application.process.binary".into(), "player-bin".into()),
                ("application.id".into(), "org.example.Player".into()),
                ("application.icon-name".into(), "generic".into()),
            ]),
        );
        let endpoint = &graph.endpoints()[0];
        assert_eq!(endpoint.name, "Player");
        assert_eq!(endpoint.property, Some(AppProperty::Binary));
        assert_eq!(endpoint.value.as_deref(), Some("player-bin"));
        assert_eq!(
            endpoint.application_id.as_deref(),
            Some("org.example.Player")
        );
        assert_eq!(endpoint.icon_name.as_deref(), Some("player"));
    }

    #[test]
    fn input_channel_count_uses_advertised_format_until_ports_appear() {
        let mut graph = Graph::default();
        graph.nodes.insert(
            10,
            Properties::from([
                ("node.name".into(), "Microphone".into()),
                ("media.class".into(), "Audio/Source".into()),
                ("device.id".into(), "8".into()),
                ("audio.channels".into(), "1".into()),
            ]),
        );
        assert_eq!(graph.endpoints()[0].channels, 1);
        for (port, index, position) in [(11, "1", "FR"), (12, "0", "FL")] {
            graph.ports.insert(
                port,
                Properties::from([
                    ("node.id".into(), "10".into()),
                    ("port.direction".into(), "out".into()),
                    ("port.id".into(), index.into()),
                    ("audio.channel".into(), position.into()),
                ]),
            );
        }
        let endpoint = &graph.endpoints()[0];
        assert_eq!(endpoint.channels, 2);
        assert_eq!(endpoint.channel_positions, ["FL", "FR"]);
    }
}
