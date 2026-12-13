use crate::{gain::GainFilter, meter::Meter, peak_delivery::MeterFrames};
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, types::ObjectType};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tributary_sdk::{
    Endpoint, EndpointKind, Snapshot, Status,
    model::{AppProperty, Config, Controls, SourceKind, Wire},
};

type Shared<T> = Arc<Mutex<T>>;
type Properties = HashMap<String, String>;
type Connection = (u32, u32);
const SILENT_SINK: &str = "tributary.internal.capture-mute";

#[derive(Default)]
struct MetadataState {
    default_sink: String,
    target_objects: HashMap<u32, String>,
    targets: HashMap<u32, String>,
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
            .property(move |id, key, _, value| {
                let mut state = event_state.borrow_mut();
                match key {
                    Some("default.audio.sink") if id == 0 => {
                        state.default_sink = value
                            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                            .and_then(|value| value["name"].as_str().map(str::to_owned))
                            .unwrap_or_default();
                    }
                    Some("target.object") => update_target(&mut state.target_objects, id, value),
                    Some("target.node") => update_target(&mut state.targets, id, value),
                    None => {
                        state.target_objects.remove(&id);
                        state.targets.remove(&id);
                        if id == 0 {
                            state.default_sink.clear();
                        }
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

    fn redirect(&self, apps: &HashSet<u32>, graph: &Graph) -> bool {
        let mut pending = false;
        let state = self.state.borrow();
        for (&app, target) in &state.target_objects {
            if target == SILENT_SINK && !apps.contains(&app) && graph.nodes.contains_key(&app) {
                self.proxy.set_property(app, "target.object", None, None);
                pending = true;
            }
        }
        let Some(default) = graph.node(&state.default_sink) else {
            return pending;
        };
        if graph.node(SILENT_SINK).is_none() {
            return pending;
        }
        for &app in apps {
            let current = &graph.nodes[&app];
            if state.target_objects.contains_key(&app)
                || state.targets.contains_key(&app)
                || current.contains_key("target.object")
                || current.contains_key("node.target")
                || prop(current, "node.dont-move") == "true"
            {
                continue;
            }
            if graph.links.values().any(|link| {
                number(link, "link.output.node") == Some(app)
                    && number(link, "link.input.node") == Some(default)
            }) {
                self.proxy.set_property(
                    app,
                    "target.object",
                    Some("Spa:String"),
                    Some(SILENT_SINK),
                );
                pending = true;
            }
        }
        pending
    }
}

fn update_target(targets: &mut HashMap<u32, String>, id: u32, value: Option<&str>) {
    if let Some(value) = value {
        targets.insert(id, value.to_owned());
    } else {
        targets.remove(&id);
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
        let value = prop(props, property.key());
        if !value.is_empty() {
            return value;
        }
        number(props, "client.id")
            .and_then(|id| self.clients.get(&id))
            .map_or("", |client| prop(client, property.key()))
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
                let name = [
                    "application.name",
                    "node.description",
                    "node.nick",
                    "node.name",
                ]
                .into_iter()
                .map(|key| prop(props, key))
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
                Some(Endpoint {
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

    fn capture_active(&self, node: u32) -> bool {
        self.links
            .values()
            .filter(|link| number(link, "link.output.node") == Some(node))
            .filter_map(|link| number(link, "link.input.node"))
            .filter_map(|id| self.nodes.get(&id))
            .any(|props| {
                prop(props, "media.class") == "Stream/Input/Audio"
                    && !prop(props, "node.name").starts_with("tributary.")
            })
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

fn patch(graph: &Graph, from: u32, to: u32, wires: &[Wire], desired: &mut HashSet<Connection>) {
    let outputs = graph.ports(from, "out");
    let inputs = graph.ports(to, "in");
    for wire in wires {
        if let (Some(&output), Some(&input)) = (
            outputs.get(usize::from(wire.from)),
            inputs.get(usize::from(wire.to)),
        ) {
            desired.insert((output, input));
        }
    }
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
            patch(graph, from, meter.stream.node_id(), &plan.wires, desired);
        }
    }
    Ok(())
}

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
                let (Some(route), Some(destination)) = (graph.node(&name), graph.node(&output))
                else {
                    continue;
                };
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
                if !source.wires.is_empty()
                    && graph.capture_active(destination)
                    && matches!(
                        source.kind,
                        SourceKind::Application {
                            mute_when_capturing: true,
                            ..
                        }
                    )
                {
                    muted_apps.extend(inputs.iter().copied());
                }
                if !inputs.is_empty() {
                    self.live_routes
                        .insert(format!("{}/{}", device.id, source.id));
                }
                for input in inputs {
                    patch(graph, input, route, &source.wires, &mut desired);
                }
                patch(graph, route, destination, &identity(count), &mut desired);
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
                self.live_routes
                    .insert(format!("{}/{}", device.id, monitor.id));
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
                patch(graph, from, route, &identity(count), &mut desired);
                patch(graph, route, to, &monitor.wires, &mut active_links);
            }
        }
        if let Some(metadata) = metadata {
            pending |= metadata.redirect(&muted_apps, graph);
            if !muted_apps.is_empty() {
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
        self.links.retain(|key, _| {
            desired.contains(key) && (existing.contains(key) || self.pending_links.contains(key))
        });
        self.pending_links.clear();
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
        let mut warning = None;
        let mut desired: Vec<_> = desired.into_iter().collect();
        desired.sort_unstable();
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
        }
        pending |= self.links.keys().any(|key| !existing.contains(key));
        Ok(Reconciled { warning, pending })
    }
}

fn channel_buffer<'a>(frame: &'a mut tributary_sdk::Peaks, key: &str) -> &'a mut Vec<f32> {
    if !frame.contains_key(key) {
        frame.insert(key.to_owned(), Vec::new());
    }
    frame.get_mut(key).unwrap()
}

pub fn run(snapshot: Shared<Snapshot>, status: Shared<Status>, peaks: Shared<MeterFrames>) {
    pw::init();
    loop {
        let error = match session(snapshot.clone(), status.clone(), peaks.clone()) {
            Ok(()) => return,
            Err(error) => Some(error.to_string()),
        };
        *status.lock().unwrap() = Status {
            error,
            ..Status::default()
        };
        *peaks.lock().unwrap() = MeterFrames::default();
        thread::sleep(Duration::from_secs(1));
    }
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
    let quit = mainloop.clone();
    let _core_events = core
        .add_listener_local()
        .error(move |id, _, result, message| {
            eprintln!("PipeWire {id} ({result}): {message}");
            if id == pw::core::PW_ID_CORE && result == -32 {
                quit.quit();
            }
        })
        .register();
    let shutting_down = Rc::new(Cell::new(false));
    let _terminate = mainloop.loop_().add_signal_local(pw::loop_::Signal::TERM, {
        let mainloop = mainloop.clone();
        let shutting_down = shutting_down.clone();
        let metadata = metadata.clone();
        let graph = graph.clone();
        move || {
            shutting_down.set(true);
            if let Some((_, metadata)) = metadata.borrow().as_ref() {
                metadata.redirect(&HashSet::new(), &graph.borrow());
            }
            mainloop.quit();
        }
    });
    let router = Rc::new(RefCell::new(Router::default()));
    let meter_router = router.clone();
    let rate = Duration::from_millis(200);
    let _timer = mainloop.loop_().add_timer({
        let core = core.clone();
        let cached = RefCell::new(None::<Snapshot>);
        move |_| {
            let mut cached = cached.borrow_mut();
            {
                let Ok(latest) = snapshot.try_lock() else {
                    return;
                };
                let changed = cached
                    .as_ref()
                    .is_none_or(|old| old.revision != latest.revision);
                if !changed && !dirty.get() {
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
                    if result.pending {
                        dirty.set(true);
                    }
                    result.warning
                }
                Err(error) => {
                    dirty.set(true);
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
    });
    let meter_rate = tributary_sdk::metering::METER_INTERVAL;
    let next_peaks = RefCell::new(MeterFrames::default());
    let meter_timer = mainloop.loop_().add_timer(move |_| {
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
    _timer.update_timer(Some(rate), Some(rate)).into_result()?;
    mainloop.run();
    if shutting_down.get() {
        Ok(())
    } else {
        Err(anyhow!("PipeWire disconnected. Reconnecting…"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
