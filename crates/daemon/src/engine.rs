mod capture;
mod equalizer;
pub(crate) mod mixer;
mod priority;
mod session;
use crate::{gain::GainFilter, meter::Meter, peak_delivery::MeterFrames};
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, types::ObjectType};
use std::{
    cell::{Cell, OnceCell, RefCell},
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
    output_request: Option<priority::OutputRequest>,
    default_output: Option<String>,
    configured_input: Option<String>,
    configured_output: Option<String>,
    default_input: Option<String>,
    targets: HashMap<u32, (String, String)>,
    legacy_targets: HashMap<u32, String>,
    claims: HashMap<u32, mixer::routing::Claim>,
    restore: HashMap<u32, (String, String)>,
}

struct Metadata {
    input_priority: RefCell<priority::Tracker>,
    output_priority: RefCell<priority::Tracker>,
    writable: bool,
    _listener: pw::metadata::MetadataListener,
    proxy: pw::metadata::Metadata,
    state: Rc<RefCell<MetadataState>>,
}

impl Metadata {
    fn new(proxy: pw::metadata::Metadata, dirty: Rc<Cell<bool>>, writable: bool) -> Self {
        let state = Rc::new(RefCell::new(MetadataState::default()));
        let event_state = state.clone();
        let listener = proxy
            .add_listener_local()
            .property(move |id, key, kind, value| {
                let mut state = event_state.borrow_mut();
                match key {
                    Some(mixer::routing::CLAIM_KEY) => {
                        if let Some(claim) = value.and_then(|v| serde_json::from_str(v).ok()) {
                            state.claims.insert(id, claim);
                        } else {
                            state.claims.remove(&id);
                        }
                    }
                    Some("target.node") => {
                        if let Some(value) = value {
                            state.legacy_targets.insert(id, value.into());
                        } else {
                            state.legacy_targets.remove(&id);
                        }
                    }
                    Some(
                        "default.audio.sink"
                        | "default.audio.source"
                        | "default.configured.audio.sink"
                        | "default.configured.audio.source",
                    ) if id == 0 => {
                        let name = value
                            .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
                            .and_then(|v| v.get("name")?.as_str().map(str::to_owned));
                        match key {
                            Some("default.audio.sink") => state.default_output = name,
                            Some("default.audio.source") => state.default_input = name,
                            Some("default.configured.audio.sink") => state.configured_output = name,
                            _ => state.configured_input = name,
                        }
                    }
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
                        if id == 0 {
                            state.default_output = None;
                            state.default_input = None;
                            state.configured_output = None;
                            state.configured_input = None;
                        }
                        state.targets.remove(&id);
                        state.restore.remove(&id);
                        state.legacy_targets.remove(&id);
                        state.claims.remove(&id);
                    }
                    _ => return 0,
                }
                dirty.set(true);
                0
            })
            .register();
        Self {
            writable,
            input_priority: Default::default(),
            output_priority: Default::default(),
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
        let Some(silent) = graph.node(SILENT_SINK).filter(|_| !apps.is_empty()) else {
            return result;
        };
        if graph.ports(silent, "in").len() < 2 {
            return result;
        }
        let mut audible = HashSet::new();
        let mut redirected = HashSet::new();
        for (app, sink) in graph.linked_nodes().filter(|(app, _)| apps.contains(app)) {
            if sink == silent {
                redirected.insert(app);
            } else if graph.external_sink(sink) {
                audible.insert(app);
            }
        }
        for app in audible {
            let Some(stream) = graph.nodes.get(&app) else {
                continue;
            };
            // WirePlumber gives target.object metadata precedence over an
            // explicit node target, a legacy target.node or the system default.
            // Leave those lower-priority selections in place for restoration.
            let previous = state.targets.get(&app);
            let owns = previous.is_some_and(|(_, target)| target == SILENT_SINK);
            let movable = self.writable
                && graph
                    .streams
                    .get(&app)
                    .is_some_and(mixer::MixerNode::movable)
                && !redirected.contains(&app);
            if owns || !movable {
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
    session: Option<session::SessionSettings>,
    group_alerts: Cell<bool>,
    index: OnceCell<GraphIndex>,
    streams: BTreeMap<u32, mixer::MixerNode>,
    captures: BTreeMap<u32, capture::CaptureNode>,
    outputs: BTreeMap<u32, mixer::MixerNode>,
    inputs: BTreeMap<u32, mixer::MixerNode>,
    devices: BTreeMap<u32, mixer::MixerDevice>,
    nodes: BTreeMap<u32, Properties>,
    ports: BTreeMap<u32, Properties>,
    links: BTreeMap<u32, Properties>,
    clients: BTreeMap<u32, Properties>,
}

// Rebuild once after a registry burst, never per route, channel or gain edit.
// Iterate the ordered registry so duplicate names still resolve to the lowest ID.
#[derive(Default)]
struct GraphIndex {
    names: HashMap<String, u32>,
    ports: HashMap<u32, PortBank>,
    applications: HashMap<&'static str, HashMap<String, Vec<u32>>>,
    idle_applications: Vec<String>,
}

#[derive(Default)]
struct PortBank {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
}

impl Graph {
    fn index(&self) -> &GraphIndex {
        self.index.get_or_init(|| {
            let mut index = GraphIndex::default();
            for (&id, props) in &self.nodes {
                let name = prop(props, "node.name");
                if !name.is_empty() {
                    index.names.entry(name.into()).or_insert(id);
                }
                if prop(props, "media.class") == "Stream/Output/Audio"
                    && !name.starts_with("tributary.eq.")
                    && name != "tributary.microphone-preview"
                {
                    for property in [AppProperty::Name, AppProperty::Binary, AppProperty::Flatpak] {
                        let value = self.application(props, property);
                        if !value.is_empty() {
                            index
                                .applications
                                .entry(property.key())
                                .or_default()
                                .entry(value.into())
                                .or_default()
                                .push(id);
                        }
                    }
                }
            }
            // Proton can close playback on focus loss but keep the audio
            // client open. Only expose executable names, not every helper,
            // session manager or capture client as a possible source.
            let playing = index.applications.get(AppProperty::Name.key());
            index.idle_applications = self
                .clients
                .values()
                .map(|client| prop(client, "application.name"))
                .filter(|name| {
                    name.rsplit_once('.').is_some_and(|(stem, ext)| {
                        !stem.trim().is_empty() && ext.eq_ignore_ascii_case("exe")
                    }) && !playing.is_some_and(|apps| apps.contains_key(*name))
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect();
            for (&id, props) in &self.ports {
                let Some(node) = number(props, "node.id") else {
                    continue;
                };
                let bank = index.ports.entry(node).or_default();
                match prop(props, "port.direction") {
                    "in" => bank.inputs.push(id),
                    "out" => bank.outputs.push(id),
                    _ => {}
                }
            }
            for bank in index.ports.values_mut() {
                for ports in [&mut bank.inputs, &mut bank.outputs] {
                    ports.sort_unstable_by_key(|&id| {
                        (number(&self.ports[&id], "port.id").unwrap_or(id), id)
                    });
                }
            }
            index
        })
    }

    fn node(&self, name: &str) -> Option<u32> {
        self.index().names.get(name).copied()
    }

    fn ports(&self, node: u32, direction: &str) -> &[u32] {
        let Some(bank) = self.index().ports.get(&node) else {
            return &[];
        };
        match direction {
            "out" => &bank.outputs,
            "in" => &bank.inputs,
            _ => &[],
        }
    }

    fn matching_streams(&self, property: AppProperty, value: &str) -> &[u32] {
        self.index()
            .applications
            .get(property.key())
            .and_then(|apps| apps.get(value))
            .map_or(&[], Vec::as_slice)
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

    // Wine and Proton give unrelated games the same process binary. Some
    // clients also inherit Steam's desktop or Flatpak ID. Use the actual
    // application name for both the fader and new capture rules. The index
    // still matches existing explicit binary and Flatpak rules unchanged.
    fn hosted_app_name<'a>(&'a self, props: &'a Properties) -> Option<&'a str> {
        let name = self.application(props, AppProperty::Name);
        if name.trim().is_empty() || is_steam(name) {
            return None;
        }
        let binary = self.application(props, AppProperty::Binary);
        (matches!(
            binary,
            "wine" | "wine64" | "wine-preloader" | "wine64-preloader"
        ) || is_steam(self.application(props, AppProperty::Flatpak))
            || is_steam(self.app_property(props, "application.id")))
        .then_some(name)
    }

    fn endpoints(&self) -> Vec<Endpoint> {
        let mut endpoints: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|(&id, props)| {
                let node = prop(props, "node.name");
                let (kind, direction) = match prop(props, "media.class") {
                    class if mixer::input_node(class, node, props.contains_key("device.id")) => {
                        (EndpointKind::Input, "out")
                    }
                    // Virtual playback sinks (including Sunshine) need no hardware device.
                    "Audio/Sink" if self.mixer_output(id) => (EndpointKind::Output, "in"),
                    "Stream/Output/Audio"
                        if !node.is_empty() && !node.starts_with("tributary.") =>
                    {
                        (EndpointKind::Application, "out")
                    }
                    _ => return None,
                };
                let name = match kind {
                    EndpointKind::Output => mixer::display_name(props, node),
                    EndpointKind::Input if node.starts_with("tributary.") => {
                        mixer::display_name(props, node)
                    }
                    EndpointKind::Input | EndpointKind::Application => {
                        let (app_name, fallback) = if kind == EndpointKind::Application {
                            (self.application(props, AppProperty::Name), "Application")
                        } else {
                            (prop(props, "application.name"), "Audio input")
                        };
                        if app_name.is_empty() {
                            mixer::display_name(props, fallback)
                        } else {
                            app_name
                        }
                    }
                };
                let hosted =
                    kind == EndpointKind::Application && self.hosted_app_name(props).is_some();
                let (property, value) = if hosted {
                    (Some(AppProperty::Name), Some(name.to_owned()))
                } else {
                    [AppProperty::Flatpak, AppProperty::Binary, AppProperty::Name]
                        .into_iter()
                        .find_map(|property| {
                            let value = self.application(props, property);
                            (!value.is_empty()).then(|| (Some(property), Some(value.to_owned())))
                        })
                        .unwrap_or_default()
                };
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
                let mut channel_names = Vec::new();
                if kind != EndpointKind::Application {
                    channel_names = ports
                        .iter()
                        .take(64)
                        .map(|port| {
                            let p = &self.ports[port];
                            let alias = prop(p, "port.alias")
                                .rsplit(':')
                                .next()
                                .unwrap_or("")
                                .trim();
                            let port_name = prop(p, "port.name");
                            let label = if alias.is_empty() { port_name } else { alias };
                            let position = prop(p, "audio.channel");
                            // Generic driver labels add no information to the index and position.
                            if label == position
                                || ["capture_", "playback_", "monitor_"]
                                    .iter()
                                    .any(|prefix| label.strip_prefix(prefix) == Some(position))
                            {
                                String::new()
                            } else {
                                label.to_owned()
                            }
                        })
                        .collect();
                    if channel_names.iter().all(String::is_empty) {
                        channel_names.clear();
                    }
                }
                let hint = |key| {
                    let value = self.app_property(props, key);
                    (kind == EndpointKind::Application
                        && !value.is_empty()
                        && !(hosted && is_steam(value)))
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
                    channel_names,
                    property,
                    value,
                })
            })
            .collect();
        endpoints.sort_by(|a, b| {
            a.node
                .starts_with("tributary.")
                .cmp(&b.node.starts_with("tributary."))
                .then_with(|| a.name.cmp(&b.name))
        });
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
                && (!prop(props, "node.name").starts_with("tributary.")
                    || prop(props, "node.name").starts_with("tributary.eq."))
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

fn is_steam(id: &str) -> bool {
    id.eq_ignore_ascii_case("steam")
        || id.eq_ignore_ascii_case("com.valvesoftware.Steam")
        || id.eq_ignore_ascii_case("org.valvesoftware.Steam")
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
    // Drop owned links before their ports on session teardown.
    links: HashMap<Connection, pw::link::Link>,
    equalizers: equalizer::Equalizers,
    nodes: HashMap<String, OwnedNode>,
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

fn create_node(
    core: &pw::core::Core,
    name: &str,
    spec: &NodeSpec,
    managed: bool,
) -> Result<pw::node::Node> {
    let mut props = properties! {
        "factory.name" => "support.null-audio-sink",
        "node.name" => name,
        "node.description" => spec.description.as_str(),
        "media.class" => spec.class,
        "audio.channels" => spec.channels.to_string(),
        "audio.position" => port_names(spec.channels),
        "monitor.channel-volumes" => "true",
        "monitor.passthrough" => "true",
        "node.virtual" => "true",
        "priority.session" => if name == SILENT_SINK { "-10000" } else { "0" },
        "node.hidden" => if name == SILENT_SINK { "true" } else { "false" },
    };
    // When policy is present, wait for its port configuration before
    // making any links. Starting the adapter with our own ports can race
    // WirePlumber's PortConfig, stalling unrelated stream moves.
    if !managed {
        props.insert(
            "adapter.auto-port-config",
            "{ mode = dsp monitor = true position = preserve }",
        );
    }
    Ok(core.create_object("adapter", &props)?)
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
    graph: &'a Graph,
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
) -> Result<Vec<(String, Meter)>> {
    let retired = meters
        .extract_if(|id, meter| {
            plans
                .get(id)
                .is_none_or(|plan| plan.width != meter.channels())
        })
        .collect();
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
    Ok(retired)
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
        let mut warning = self
            .equalizers
            .reconcile(core, graph, config)
            .err()
            .map(|e| e.to_string());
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
                            class: "DSP/Audio",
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
                        .matching_streams(*property, value)
                        .iter()
                        .copied()
                        .filter(|id| {
                            !(config.system_sounds.grouped
                                && config.system_sounds.exclude_from_app_sources
                                && graph.is_alert(&graph.nodes[id]))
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
                            class: "DSP/Audio",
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
                // A mix feeding its own sink bypasses the configured device cycle checks.
                if !graph.mixer_output(to) || monitor.node.starts_with("tributary.") {
                    continue;
                }
                let to = graph
                    .node(&equalizer::input_name(&monitor.node))
                    .unwrap_or(to);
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
        if let Some(metadata) = metadata {
            metadata.reconcile_app_outputs(graph, &config.application_outputs, &muted_apps);
            let redirect = metadata.redirect(&muted_apps, graph);
            warning = redirect.warning.or(warning);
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
        let retired_meters = attach_meters(
            core,
            graph,
            requested_meters,
            &mut self.meters,
            "meter",
            &mut desired,
        )?;
        let retired_jacks = attach_meters(
            core,
            graph,
            jack_plans,
            &mut self.jack_meters,
            "jack-meter",
            &mut desired,
        )?;
        desired.extend(active_links.iter().copied());
        let mut removed = HashSet::new();
        let retired_nodes: Vec<_> = self
            .nodes
            .extract_if(|name, node| {
                let keep = wanted.get(name).is_some_and(|(spec, _)| spec == &node.spec);
                if !keep {
                    removed.extend(graph.node(name));
                }
                !keep
            })
            .collect();
        desired.retain(|&(from, to)| {
            ![from, to]
                .into_iter()
                .filter_map(|port| graph.node_for_port(port))
                .any(|node| removed.contains(&node))
        });
        // PipeWire destroys attached links when a port disappears. Release
        // our link proxies first to avoid issuing a second destroy per link.
        self.pending_links
            .retain(|key| desired.contains(key) && !existing.contains(key));
        self.links.retain(|key, _| {
            desired.contains(key) && (existing.contains(key) || self.pending_links.contains(key))
        });
        drop((retired_nodes, retired_meters, retired_jacks));
        for (name, (spec, gain)) in wanted {
            if graph.node(&name).is_some_and(|id| removed.contains(&id)) {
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
                            _proxy: create_node(core, entry.key(), &spec, metadata.is_some())?,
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
            if !edges.get(&from).is_some_and(|out| out.contains(&to))
                && would_cycle(from, to, &edges)
            {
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
    snapshot: crate::SharedSnapshot,
    status: crate::audio_status::AudioStatus,
    peaks: Shared<MeterFrames>,
    mixer_control: mixer::MixerControl,
    config_changed: Arc<AtomicBool>,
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
        let session = session(
            snapshot.clone(),
            status.clone(),
            peaks.clone(),
            mixer_control.clone(),
            config_changed.clone(),
        );
        mixer_control.disconnect();
        let error = match session {
            Ok(()) => return Ok(()),
            Err(error) => Some(error.to_string()),
        };
        status.publish(Status {
            error,
            ..Status::default()
        });
        *peaks.lock().unwrap() = MeterFrames::default();
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn session(
    snapshot: crate::SharedSnapshot,
    status: crate::audio_status::AudioStatus,
    peaks: Shared<MeterFrames>,
    mixer_control: mixer::MixerControl,
    config_changed: Arc<AtomicBool>,
) -> Result<()> {
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    // WirePlumber uses the Manager category for desktop mixers, including
    // sandboxed clients that have access to the PipeWire socket.
    let core = context.connect_rc(Some(properties! {
        "application.name" => "Tributary",
        "media.category" => "Manager",
    }))?;
    let registry = core.get_registry_rc()?;
    let registry_weak = registry.downgrade();
    let metadata = Rc::new(RefCell::new(None::<(u32, Metadata)>));
    let metadata_add = metadata.clone();
    let metadata_remove = metadata.clone();
    let graph = Rc::new(RefCell::new(Graph::default()));
    let dirty = Rc::new(Cell::new(true));
    let controls_dirty = Rc::new(mixer::ControlChanges::new(mixer_control.clone()));
    let controls_add = controls_dirty.clone();
    let dirty_add = dirty.clone();
    let dirty_remove = dirty.clone();
    let add = graph.clone();
    let mixer_graph = Rc::downgrade(&graph);
    let device_core = core.clone();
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
                    metadata_add.replace(Some((
                        global.id,
                        Metadata::new(
                            proxy,
                            dirty_add.clone(),
                            global
                                .permissions
                                .contains(pw::permissions::PermissionFlags::W),
                        ),
                    )));
                    dirty_add.set(true);
                }
                return;
            }
            let mut graph = add.borrow_mut();
            if global.type_ == ObjectType::Metadata
                && props.get("metadata.name") == Some("sm-settings")
            {
                if let Some(registry) = registry_weak.upgrade()
                    && let Ok(proxy) = registry.bind(global)
                {
                    graph.session = Some(session::SessionSettings::new(
                        global.id,
                        proxy,
                        global
                            .permissions
                            .contains(pw::permissions::PermissionFlags::W),
                        controls_add.clone(),
                    ));
                    controls_add.mark();
                }
                return;
            }
            if global.type_ == ObjectType::Node
                && props.get("media.class") == Some("Stream/Input/Audio")
                && !props.get("node.name").is_some_and(|name| {
                    name.starts_with("tributary.meter.")
                        || name.starts_with("tributary.jack-meter.")
                })
                && global
                    .permissions
                    .contains(pw::permissions::PermissionFlags::X)
                && let Some(registry) = registry_weak.upgrade()
                && let Ok(node) = registry.bind(global)
            {
                graph.captures.insert(
                    global.id,
                    capture::CaptureNode::new(node, controls_add.clone()),
                );
            }
            if global.type_ == ObjectType::Device
                && props.get("media.class") == Some("Audio/Device")
                && global
                    .permissions
                    .contains(pw::permissions::PermissionFlags::X)
                && let Some(registry) = registry_weak.upgrade()
                && let Ok(device) = registry.bind(global)
            {
                graph.devices.insert(
                    global.id,
                    mixer::MixerDevice::new(
                        &device_core,
                        device,
                        global
                            .permissions
                            .contains(pw::permissions::PermissionFlags::W),
                        controls_add.clone(),
                    ),
                );
                dirty_add.set(true);
                return;
            }
            let class = props.get("media.class").unwrap_or_default();
            let name = props.get("node.name").unwrap_or_default();
            if global.type_ == ObjectType::Node
                && ((class == "Stream/Output/Audio" && !name.starts_with("tributary."))
                    || mixer::input_node(class, name, props.get("device.id").is_some())
                    || mixer::output_node(class, name))
                && props.get("node.link-group").is_none()
                && global.permissions.contains(
                    pw::permissions::PermissionFlags::W | pw::permissions::PermissionFlags::X,
                )
                && let Some(registry) = registry_weak.upgrade()
                && let Ok(node) = registry.bind(global)
            {
                let controls = match props.get("media.class") {
                    Some("Audio/Sink") => &mut graph.outputs,
                    Some("Audio/Source" | "Audio/Source/Virtual") => &mut graph.inputs,
                    _ => &mut graph.streams,
                };
                controls.insert(
                    global.id,
                    mixer::MixerNode::new(
                        node,
                        global.id,
                        mixer_graph.clone(),
                        dirty_add.clone(),
                        controls_add.clone(),
                    ),
                );
            }
            if matches!(
                global.type_,
                ObjectType::Node | ObjectType::Port | ObjectType::Client
            ) {
                graph.index.take();
            }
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
            if graph
                .session
                .as_ref()
                .is_some_and(|settings| settings.id == id)
            {
                graph.session = None;
                dirty_remove.set(true);
            }
            graph.streams.remove(&id);
            graph.captures.remove(&id);
            graph.outputs.remove(&id);
            graph.inputs.remove(&id);
            if graph.devices.remove(&id).is_some() {
                dirty_remove.set(true);
            }
            // Registry global IDs are unique across object types.
            if graph.nodes.remove(&id).is_some()
                || graph.ports.remove(&id).is_some()
                || graph.clients.remove(&id).is_some()
            {
                graph.index.take();
                dirty_remove.set(true);
            } else if graph.links.remove(&id).is_some() {
                dirty_remove.set(true);
            }
        })
        .register();
    let router = Rc::new(RefCell::new(Router::default()));
    let command_router = router.clone();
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
    let reconcile = Rc::new({
        let peaks = peaks.clone();
        let graph = graph.clone();
        let metadata = metadata.clone();
        let config_changed = config_changed.clone();
        let dirty = dirty.clone();
        let controls_dirty = controls_dirty.clone();
        let retry = Cell::new(false);
        let core = core.clone();
        let cached = RefCell::new(None::<Arc<Snapshot>>);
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
                        metadata.release_outputs(&graph);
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
            let latest = {
                let Ok(latest) = snapshot.try_lock() else {
                    return;
                };
                config_changed.store(false, Ordering::Relaxed);
                latest.clone()
            };
            let controls = controls_dirty.take();
            let graph = graph.borrow();
            let alerts = latest.config.system_sounds;
            let was_grouped = graph.group_alerts.replace(alerts.grouped);
            if alerts.grouped {
                if !was_grouped {
                    graph.preserve_running_alerts();
                } else if controls || dirty.get() {
                    graph.start_alerts(alerts);
                }
            }
            if cached
                .as_ref()
                .is_some_and(|old| old.revision == latest.revision)
                && !dirty.get()
                && !retry.get()
                && !router.borrow().equalizers.rates_changed()
            {
                // Native gain, balance and mute callbacks don't change any links.
                let router = router.borrow();
                if controls {
                    let mixer = metadata
                        .borrow()
                        .as_ref()
                        .map(|(_, m)| graph.mixer_state(m, &router.equalizers));
                    status.update(|status| {
                        if status.mixer == mixer {
                            return false;
                        }
                        status.mixer = mixer;
                        true
                    });
                } else if router.equalizers.has_dynamics() {
                    status.update(|status| {
                        let mut changed = false;
                        if let Some(mixer) = &mut status.mixer {
                            for output in &mut mixer.outputs {
                                let activity = router.equalizers.activity(&output.key);
                                changed |= output.dynamic_gain_db != activity;
                                output.dynamic_gain_db = activity;
                            }
                        }
                        changed
                    });
                }
                return;
            }
            dirty.set(false);
            *cached = Some(latest.clone());
            let result = router.borrow_mut().reconcile(
                &core,
                &graph,
                &latest.config,
                metadata.borrow().as_ref().map(|(_, metadata)| metadata),
            );
            let mut warning = match result {
                Ok(result) => {
                    retry.set(result.pending);
                    result.warning
                }
                Err(error) => {
                    retry.set(true);
                    Some(error.to_string())
                }
            };
            let metadata = metadata.borrow();
            let endpoints = graph.endpoints();
            if let Some((_, m)) = metadata.as_ref() {
                m.update_priorities(&graph, &latest.config, &endpoints);
                if let Err(error) = m.apply_output_preferences(&graph, &latest.config) {
                    warning.get_or_insert_with(|| error.to_string());
                }
            }
            let mixer = metadata
                .as_ref()
                .map(|(_, m)| graph.mixer_state(m, &router.borrow().equalizers));
            let router = router.borrow();
            // Tap identities and gains change only during reconciliation.
            // Subscribers can read a bank without holding the engine's lock.
            let bank = crate::peak_delivery::MeterBank {
                outputs: router
                    .equalizers
                    .taps()
                    .map(|(key, n, tap)| (key.clone(), (n, tap.clone())))
                    .collect(),
                taps: router
                    .meters
                    .iter()
                    .chain(&router.jack_meters)
                    .filter_map(|(id, meter)| Some((id.clone(), meter.tap(meter.vu_gain?))))
                    .collect(),
            };
            peaks.lock().unwrap().bank = Arc::new(bank);
            status.publish(Status {
                config_revision: Some(latest.revision),
                mixer,
                connected: true,
                endpoints,
                live_routes: router.live_routes.clone(),
                error: warning,
                meter_block_ns: Default::default(),
            });
        }
    });
    let wake = reconcile.clone();
    let topology_pending = dirty.clone();
    let committed = config_changed.clone();
    let _commands = mixer_control.listen(
        mainloop.loop_(),
        command_router,
        graph,
        metadata,
        move || {
            // A new node's initial controls can arrive halfway through a
            // registry burst. Let the graph tick settle those changes. A
            // committed edit or a steady-state control still wakes immediately.
            if !topology_pending.get() || committed.load(Ordering::Acquire) {
                wake();
            }
        },
    )?;
    let last_poll = Cell::new(Instant::now());
    let meter_rate = tributary_sdk::metering::METER_INTERVAL;
    let next_peaks = RefCell::new(Arc::new(tributary_sdk::Peaks::default()));
    let meter_timer = mainloop.loop_().add_timer(move |_| {
        // Coalesce PipeWire registry bursts on an existing tick. Without a graph
        // change, config polling and retrying pending operations keep their slower cadence.
        let now = Instant::now();
        meter_router.borrow_mut().equalizers.expire_auditions(now);
        if dirty.get()
            || controls_dirty.pending()
            || config_changed.load(Ordering::Acquire)
            || now.duration_since(last_poll.get()) >= poll_interval
        {
            last_poll.set(now);
            reconcile();
        }
        let router = meter_router.borrow();
        let mut next = next_peaks.borrow_mut();
        let frame = Arc::make_mut(&mut next);
        frame.retain(|id, _| router.meters.contains_key(id));
        for (id, meter) in &router.meters {
            meter.read_into(channel_buffer(frame, id));
        }
        std::mem::swap(&mut peaks.lock().unwrap().peaks, &mut *next);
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
    fn idle_game_clients_never_create_playback_ports_or_duplicate_a_stream() {
        let mut graph = Graph::default();
        for (id, name) in [(1, "WirePlumber"), (2, "MOUSE.exe"), (3, "MOUSE.exe")] {
            graph.clients.insert(
                id,
                Properties::from([("application.name".into(), name.into())]),
            );
        }
        assert!(graph.endpoints().is_empty());
        assert_eq!(graph.index().idle_applications, ["MOUSE.exe"]);
        graph.nodes.insert(
            4,
            Properties::from([
                ("node.name".into(), "Game".into()),
                ("media.class".into(), "Stream/Output/Audio".into()),
                ("client.id".into(), "2".into()),
            ]),
        );
        graph.index.take();
        assert!(graph.index().idle_applications.is_empty());
        assert_eq!(graph.endpoints()[0].name, "MOUSE.exe");
    }

    #[test]
    fn index_preserves_stream_order_and_client_fallback_across_reuse() {
        let mut graph = Graph::default();
        graph.clients.insert(
            2,
            Properties::from([("application.name".into(), "Player".into())]),
        );
        for id in [99, 42, 11, 12] {
            let mut props = Properties::from([
                ("media.class".into(), "Stream/Output/Audio".into()),
                ("node.name".into(), "same-name".into()),
                ("client.id".into(), "2".into()),
            ]);
            if id == 11 {
                props.insert("node.name".into(), "tributary.eq.a.playback".into());
            } else if id == 12 {
                props.insert("node.name".into(), "tributary.microphone-preview".into());
            }
            graph.nodes.insert(id, props);
        }
        assert_eq!(graph.node("same-name"), Some(42));
        assert_eq!(
            graph.matching_streams(AppProperty::Name, "Player"),
            &[42, 99]
        );
        graph
            .nodes
            .get_mut(&42)
            .unwrap()
            .insert("application.name".into(), "Other".into());
        graph.index.take();
        assert_eq!(graph.matching_streams(AppProperty::Name, "Player"), &[99]);
        assert_eq!(graph.matching_streams(AppProperty::Name, "Other"), &[42]);
    }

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
    fn routing_offers_the_same_virtual_outputs_as_the_mixer() {
        let mut graph = Graph::default();
        for (id, node) in [
            (1, "sink-sunshine-surround51"),
            (2, "tributary.internal.capture-mute"),
            (3, "filter-input"),
            (4, ""),
        ] {
            let mut props = Properties::from([
                ("node.name".into(), node.into()),
                ("media.class".into(), "Audio/Sink".into()),
                ("application.name".into(), "PulseAudio".into()),
                ("node.description".into(), "Sunshine 5.1".into()),
                ("audio.channels".into(), "6".into()),
            ]);
            if id == 3 {
                props.insert("node.link-group".into(), "filter".into());
            }
            graph.nodes.insert(id, props);
        }
        let outputs = graph.endpoints();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].kind, EndpointKind::Output);
        assert_eq!(outputs[0].name, "Sunshine 5.1");
        assert_eq!(outputs[0].node, "sink-sunshine-surround51");
        assert_eq!(outputs[0].channels, 6);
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
        graph.index.take();
        let endpoint = &graph.endpoints()[0];
        assert_eq!(endpoint.channels, 2);
        assert_eq!(endpoint.channel_positions, ["FL", "FR"]);
    }
}
