//! Select hardware channels before committing a new source or monitor.
//! Channel mapping remains editable through the usual patchbay cables.
use super::{Choice, Sections, View};
use gpui::{Context, Window};
use std::rc::Rc;
use tributary_sdk::{
    Endpoint, EndpointKind,
    channels::{PortSelection, endpoint_labels},
    model::{Monitor, Source, SourceKind},
};

struct Destination {
    mix: String,
    endpoint: Endpoint,
}

impl Destination {
    fn choice(self: &Rc<Self>, name: String, selection: Option<PortSelection>) -> Choice {
        let dest = self.clone();
        Choice {
            name,
            app: None,
            edit: Rc::new(move |view, _, _| dest.connect(view, selection)),
        }
    }

    fn connect(&self, view: &mut View, selection: Option<PortSelection>) -> bool {
        let ep = &self.endpoint;
        if view.state.status.endpoint(ep.kind, &ep.node) != Some(ep) {
            view.notice(
                "The device or its ports changed. Reopen the device list.",
                None,
            );
            return false;
        }
        let saved = view.try_commit(
            |config| {
                let mix = config
                    .device_mut(&self.mix)
                    .ok_or("The mix is unavailable.")?;
                let count = mix.channels.len();
                let wires = selection
                    .map(|s| s.wires(ep, count))
                    .transpose()
                    .map_err(|_| "Choose ports available in this mix.")?;
                if ep.kind == EndpointKind::Input {
                    let mut route = Source::new(
                        &ep.name,
                        SourceKind::Hardware {
                            node: ep.node.clone(),
                        },
                        ep.channels,
                        count,
                    );
                    if let Some(wires) = wires {
                        route.wires = wires;
                    }
                    mix.sources.push(route);
                } else {
                    let mut monitor = Monitor::new(&ep.name, &ep.node, count, ep.channels);
                    if let Some(wires) = wires {
                        monitor.wires = wires;
                    }
                    mix.monitors.push(monitor);
                }
                Ok(())
            },
            None,
        );
        if saved {
            if view.selected.as_ref() != Some(&self.mix) {
                view.select(Some(self.mix.clone()));
            }
            view.show_monitors = ep.kind == EndpointKind::Output;
        }
        saved
    }

    fn pick(self: &Rc<Self>, view: &mut View, win: &mut Window, cx: &mut Context<View>) {
        let ep = &self.endpoint;
        let input = ep.kind == EndpointKind::Input;
        let names = endpoint_labels(Some(ep), 0);
        let width = view
            .state
            .snapshot
            .as_ref()
            .and_then(|s| s.config.device(&self.mix))
            .map_or(0, |m| m.channels.len());
        let mut sections = Vec::new();
        if width >= 2 {
            let pairs = (0..names.len().saturating_sub(1))
                .step_by(2)
                .map(|i| {
                    self.choice(
                        format!("{}–{}  ·  {} / {}", i + 1, i + 2, names[i], names[i + 1]),
                        Some(PortSelection::Pair(i)),
                    )
                })
                .collect();
            sections.push((
                if input {
                    "Stereo pair into mix 1–2"
                } else {
                    "Stereo pair from mix 1–2"
                },
                pairs,
            ));
        }
        let singles = names
            .iter()
            .enumerate()
            .map(|(i, label)| {
                self.choice(
                    format!("{}  ·  {label}", i + 1),
                    Some(PortSelection::Mono(i)),
                )
            })
            .collect();
        sections.push((
            if !input {
                "Single output from mix 1"
            } else if width >= 2 {
                "Mono input to both sides of mix 1–2"
            } else {
                "Mono input"
            },
            singles,
        ));
        if width > 2 && ep.channels > 2 {
            let n = width.min(ep.channels);
            sections.insert(
                0,
                (
                    "Multichannel",
                    vec![self.choice(format!("Map 1–{n} in order"), None)],
                ),
            );
        }
        let name = view.state.endpoint_name(&ep.node, &ep.name);
        let mix = view
            .state
            .snapshot
            .as_ref()
            .and_then(|s| s.config.device(&self.mix))
            .map_or("Mix", |m| m.name.as_str());
        view.picker(
            if input {
                format!("{name} → {mix}")
            } else {
                format!("{mix} → {name}")
            },
            Sections::Fixed(sections),
            win,
            cx,
        );
    }
}

impl View {
    pub(super) fn route_ports(
        &mut self,
        ep: &Endpoint,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        if self.dialog.is_some() || self.cable_drag.is_some() || self.volume_drag.is_some() {
            self.notice("Finish the current edit before choosing ports.", None);
            cx.notify();
            return;
        }
        if self.state.status.endpoint(ep.kind, &ep.node) != Some(ep) || self.state.hidden(&ep.node)
        {
            self.notice("The device changed. Choose it again.", None);
            cx.notify();
            return;
        }
        let Some(doc) = &self.state.snapshot else {
            return;
        };
        let destination = |id: &str| {
            Rc::new(Destination {
                mix: id.into(),
                endpoint: ep.clone(),
            })
        };
        if let [mix] = doc.config.devices.as_slice() {
            destination(&mix.id).pick(self, window, cx);
        } else {
            let choices = doc
                .config
                .devices
                .iter()
                .map(|mix| {
                    let dest = destination(&mix.id);
                    Choice {
                        name: mix.name.clone(),
                        app: None,
                        edit: Rc::new(move |v, w, cx| {
                            dest.pick(v, w, cx);
                            false
                        }),
                    }
                })
                .collect();
            self.picker(
                "Choose a mix",
                Sections::Fixed(vec![("Virtual devices", choices)]),
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn hardware_choices(&self, id: &str, kind: EndpointKind) -> Vec<Choice> {
        let mut devices = Vec::new();
        let mut counts = std::collections::HashMap::new();
        for ep in &self.state.status.endpoints {
            // Mix-to-mix connections use the device picker and its cycle checks.
            if ep.kind != kind || ep.node.starts_with("tributary.") || self.state.hidden(&ep.node) {
                continue;
            }
            let name = self.state.endpoint_name(&ep.node, &ep.name);
            *counts.entry(name).or_insert(0) += 1;
            devices.push((ep, name));
        }
        devices
            .into_iter()
            .map(|(ep, alias)| {
                let mut name = alias.to_owned();
                if counts[alias] > 1 {
                    name.push_str(&format!(" · {}", ep.node));
                }
                let dest = Rc::new(Destination {
                    mix: id.into(),
                    endpoint: ep.clone(),
                });
                if ep.channels > 2 || (kind == EndpointKind::Input && ep.channels == 2) {
                    Choice {
                        name: format!("{name} · {} ch…", ep.channels),
                        app: None,
                        edit: Rc::new(move |view, win, cx| {
                            dest.pick(view, win, cx);
                            false
                        }),
                    }
                } else {
                    dest.choice(name, None)
                }
            })
            .collect()
    }
}
