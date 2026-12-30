//! Default selection is event driven. Changing a level, applying an EQ or
//! reconnecting to a running session must not continually enforce a ranking.
use super::{Config, Endpoint, EndpointKind, Graph, Metadata};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};
use tributary_sdk::mixer::SelectionReason;

#[derive(Default)]
pub(super) struct Tracker {
    available: Option<BTreeSet<String>>,
    previous: Option<String>,
    configured: Option<String>,
    requested: Option<(String, SelectionReason)>,
}

impl Tracker {
    pub(super) fn reason(&self, current: Option<&str>) -> Option<SelectionReason> {
        self.requested
            .as_ref()
            .filter(|(key, _)| Some(key.as_str()) == current)
            .map(|(_, why)| *why)
    }

    fn observe(
        &mut self,
        config: &Config,
        available: BTreeSet<String>,
        active: Option<&str>,
        configured: Option<&str>,
    ) -> Option<(String, SelectionReason)> {
        let previous = std::mem::replace(&mut self.previous, active.map(str::to_owned));
        let manual = self.configured.as_deref() != configured
            && configured.is_some_and(|k| available.contains(k));
        self.configured = configured.map(str::to_owned);
        if let Some((key, _)) = &self.requested
            && (!available.contains(key)
                || (manual && configured != Some(key))
                || (previous.as_ref() == Some(key) && active != Some(key)))
        {
            self.requested = None;
        }
        let before = self.available.replace(available)?;
        let available = self.available.as_ref()?;
        if manual || *available == before {
            return None;
        }

        let rank = |node: &str| {
            config
                .endpoint_preferences
                .get(node)
                .filter(|p| !p.hidden)
                .and_then(|p| p.priority)
                .unwrap_or(u8::MAX)
        };
        let removed = previous
            .as_ref()
            .is_some_and(|key| before.contains(key) && !available.contains(key));
        let current_rank = active.map_or(u8::MAX, rank);
        let candidate = available
            .iter()
            .filter(|k| rank(k) != u8::MAX)
            .filter(|k| removed || (!before.contains(*k) && rank(k) < current_rank))
            .min_by_key(|k| rank(k))?;
        if Some(candidate.as_str()) == active {
            return None;
        }
        Some((
            candidate.clone(),
            if removed {
                SelectionReason::Fallback
            } else {
                SelectionReason::Connected
            },
        ))
    }
}

// Only a switch requested by this service may apply a starting volume or
// microphone. Never infer intent from startup, readback or a desktop override.
pub(super) struct OutputRequest {
    key: String,
    prior_output: Option<String>,
    prior_input: Option<String>,
    pub(super) keep_input: bool,
    started: Instant,
}

impl Metadata {
    pub(super) fn request_output(&self, graph: &Graph, key: &str) {
        if self.state.borrow().default_output.as_deref() == Some(key) {
            self.state.borrow_mut().output_request = None;
            return;
        }
        self.preserve_explicit_targets(graph);
        let mut state = self.state.borrow_mut();
        state.output_request = Some(OutputRequest {
            key: key.to_owned(),
            prior_output: state.configured_output.clone(),
            prior_input: state.configured_input.clone(),
            keep_input: false,
            started: Instant::now(),
        });
    }

    pub(super) fn apply_output_preferences(
        &self,
        graph: &Graph,
        config: &Config,
    ) -> anyhow::Result<()> {
        let mut state = self.state.borrow_mut();
        let Some(request) = state.output_request.take() else {
            return Ok(());
        };
        let key = request.key.as_str();
        let Some(prefs) = config.endpoint_preferences.get(key) else {
            return Ok(());
        };
        let configured = state.configured_output.as_deref();
        if request.started.elapsed() > Duration::from_secs(2)
            || graph.node(key).is_none()
            || (configured != request.prior_output.as_deref() && configured != Some(key))
        {
            return Ok(());
        }
        if state.default_output.as_deref() != Some(key) || configured != Some(key) {
            state.output_request = Some(request);
            return Ok(());
        }
        let pair = prefs.paired_input.as_deref().filter(|mic| {
            !request.keep_input
                && request.prior_input == state.configured_input
                && state.default_input.as_deref() != Some(*mic)
                && !config.endpoint_hidden(mic)
                && graph
                    .node(mic)
                    .is_some_and(|id| !graph.input_unavailable(id))
        });
        drop(state);
        let level = prefs.preferred_percent.map(|p| {
            let cap = config.output_volume(key).maximum_gain();
            graph.set_starting_volume(
                key,
                tributary_sdk::mixer::desktop_gain(f32::from(p)).min(cap),
            )
        });
        if let Some(mic) = pair {
            graph.select_default(self, mic, true)?;
        }
        level.transpose()?;
        Ok(())
    }

    pub(super) fn update_priorities(&self, graph: &Graph, config: &Config, endpoints: &[Endpoint]) {
        if !self.writable
            || !config
                .endpoint_preferences
                .values()
                .any(|p| p.priority.is_some() && !p.hidden)
        {
            self.output_priority.replace(Tracker::default());
            self.input_priority.replace(Tracker::default());
            return;
        }
        for input in [false, true] {
            let state = self.state.borrow();
            let (kind, tracker, active, configured) = if input {
                (
                    EndpointKind::Input,
                    &self.input_priority,
                    &state.default_input,
                    &state.configured_input,
                )
            } else {
                (
                    EndpointKind::Output,
                    &self.output_priority,
                    &state.default_output,
                    &state.configured_output,
                )
            };
            let available = endpoints
                .iter()
                .filter(|e| e.kind == kind && e.channels > 0)
                .filter(|e| {
                    !input
                        || graph
                            .node(&e.node)
                            .is_some_and(|id| !graph.input_unavailable(id))
                })
                .map(|e| e.node.clone())
                .collect();
            let choice = tracker.borrow_mut().observe(
                config,
                available,
                active.as_deref(),
                configured.as_deref(),
            );
            drop(state);
            if let Some((key, reason)) = choice
                && graph.select_default(self, &key, input).is_ok()
            {
                tracker.borrow_mut().requested = Some((key, reason));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn auto_selection_only_runs_on_device_edges_and_honors_manual_overrides() {
        let mut cfg = Config::default();
        for (name, rank) in [("desk", 2), ("phones", 1), ("hdmi", 3)] {
            cfg.endpoint_preferences
                .entry(name.into())
                .or_default()
                .priority = Some(rank);
        }
        let mut t = Tracker::default();
        let mut observe = |devices: &[&str], selected: &str| {
            t.observe(&cfg, names(devices), Some(selected), Some("desk"))
        };
        assert_eq!(observe(&["desk"], "desk"), None);
        assert_eq!(
            observe(&["desk", "phones"], "desk"),
            Some(("phones".into(), SelectionReason::Connected))
        );
        assert_eq!(observe(&["desk", "phones"], "phones"), None);
        assert_eq!(observe(&["desk", "phones", "hdmi"], "phones"), None);
        assert_eq!(
            observe(&["desk", "hdmi"], "hdmi"),
            Some(("desk".into(), SelectionReason::Fallback))
        );
        assert_eq!(observe(&["desk", "hdmi"], "hdmi"), None);
        assert_eq!(observe(&["desk", "hdmi", "unranked"], "hdmi"), None);
    }

    #[test]
    fn no_startup_write_or_reassertion_after_an_external_selection() {
        let mut cfg = Config::default();
        cfg.endpoint_preferences
            .entry("usb".into())
            .or_default()
            .priority = Some(1);
        let mut t = Tracker::default();
        let devices = names(&["usb", "desk"]);
        assert!(
            t.observe(&cfg, devices.clone(), Some("desk"), Some("desk"))
                .is_none()
        );
        t.requested = Some(("usb".into(), SelectionReason::Connected));
        assert!(t.reason(Some("desk")).is_none());
        assert!(
            t.observe(&cfg, devices.clone(), Some("usb"), Some("usb"))
                .is_none()
        );
        assert_eq!(t.reason(Some("usb")), Some(SelectionReason::Connected));
        assert!(
            t.observe(&cfg, devices, Some("desk"), Some("desk"))
                .is_none()
        );
        assert!(t.reason(Some("usb")).is_none());
        cfg.endpoint_preferences.get_mut("usb").unwrap().hidden = true;
        assert!(
            t.observe(&cfg, names(&["desk"]), Some("desk"), None)
                .is_none()
        );
        assert!(
            t.observe(&cfg, names(&["desk", "usb"]), Some("desk"), None)
                .is_none()
        );
    }
}
