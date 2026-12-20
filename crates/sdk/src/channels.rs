//! Channel labels shared by audio editors and device inspectors.

use crate::{Endpoint, EndpointKind, model::Wire};
use anyhow::{Result, ensure};

/// Keep legacy stereo names and newly created devices consistent on display.
pub fn display_channel_name(name: &str) -> &str {
    match name {
        "Left" => "L",
        "Right" => "R",
        name => name,
    }
}

/// Format a zero-based channel index and its saved name for display.
pub fn channel_label(index: usize, name: &str) -> String {
    let name = display_channel_name(name);
    if matches!((index, name), (0..=1, "L" | "R") | (0, "Mono")) {
        return name.to_owned();
    }
    let number = index + 1;
    if name == format!("Channel {number}") {
        format!("Ch {number}")
    } else {
        format!("{number} · {name}")
    }
}

/// Resolve channels in reported port order, retaining wired channels when a device goes offline.
pub fn endpoint_labels(endpoint: Option<&Endpoint>, wired: usize) -> Vec<String> {
    let count = endpoint.map_or(0, |item| item.channels);
    let width = if count == 0 { 2 } else { count };
    (0..width.max(wired).min(64))
        .map(|index| {
            if let Some(name) = endpoint
                .and_then(|ep| ep.channel_names.get(index))
                .filter(|name| !name.is_empty())
            {
                return name.clone();
            }
            let position = endpoint
                .and_then(|item| item.channel_positions.get(index))
                .map(String::as_str);
            match position {
                Some("FL") => "L".into(),
                Some("FR") => "R".into(),
                Some("MONO") => "Mono".into(),
                Some(p)
                    if !p.is_empty()
                        && !p.starts_with("AUX")
                        && !matches!(p, "UNK" | "UNKNOWN" | "NA") =>
                {
                    p.to_owned()
                }
                None | Some("") if count == 1 && index == 0 => "Mono".into(),
                _ => format!("Channel {}", index + 1),
            }
        })
        .collect()
}

/// One physical port or the first of two consecutive ports. Indices are zero based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortSelection {
    Mono(usize),
    Pair(usize),
}

impl PortSelection {
    /// Route live hardware to or from the first channels of a virtual mix.
    /// A mono input feeds both sides. A single output receives mix channel 1.
    pub fn wires(self, endpoint: &Endpoint, mix_channels: usize) -> Result<Vec<Wire>> {
        let first = match self {
            Self::Mono(i) | Self::Pair(i) => i,
        };
        let stereo = matches!(self, Self::Pair(_));
        ensure!(
            matches!(endpoint.kind, EndpointKind::Input | EndpointKind::Output),
            "Select an input or output device"
        );
        ensure!(
            first < endpoint.channels.min(64) && (!stereo || first + 1 < endpoint.channels.min(64)),
            "The selected ports are unavailable"
        );
        ensure!(
            (1..=64).contains(&mix_channels) && (!stereo || mix_channels >= 2),
            "Choose a mix with enough channels"
        );
        let input = endpoint.kind == EndpointKind::Input;
        let width = if stereo || (input && mix_channels > 1) {
            2
        } else {
            1
        };
        Ok((0..width)
            .map(|mix| {
                let port = first as u8 + if stereo { mix } else { 0 };
                if input {
                    Wire {
                        from: port,
                        to: mix,
                    }
                } else {
                    Wire {
                        from: mix,
                        to: port,
                    }
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;
    use crate::model::default_channel_name;

    #[test]
    fn device_and_application_lookups_match_direction_identity_and_channel_count() {
        use crate::{EndpointKind, Status, model::AppProperty};
        let output = Endpoint {
            node: "usb".into(),
            name: "Booth".into(),
            kind: EndpointKind::Output,
            channels: 2,
            channel_positions: vec![],
            channel_names: vec![],
            application_id: None,
            icon_name: None,
            property: None,
            value: None,
        };
        let app = |channels, property| Endpoint {
            node: format!("player-{channels}"),
            kind: EndpointKind::Application,
            name: "Player".into(),
            channels,
            application_id: None,
            icon_name: None,
            property: Some(property),
            value: Some("Player".into()),
            channel_positions: vec![],
            channel_names: vec![],
        };
        let status = Status {
            endpoints: vec![
                output,
                app(1, AppProperty::Name),
                app(6, AppProperty::Name),
                app(8, AppProperty::Binary),
            ],
            ..Default::default()
        };
        assert!(status.endpoint(EndpointKind::Input, "usb").is_none());
        assert_eq!(
            status.endpoint(EndpointKind::Output, "usb").unwrap().name,
            "Booth"
        );
        assert_eq!(
            status
                .application_endpoint(AppProperty::Name, "Player")
                .unwrap()
                .channels,
            6
        );
        let status = Status {
            endpoints: vec![app(8, AppProperty::Binary)],
            ..Default::default()
        };
        assert_eq!(
            status
                .application_endpoint(AppProperty::Name, "Player")
                .unwrap()
                .channels,
            8
        );
        assert!(
            status
                .application_endpoint(AppProperty::Name, "player")
                .is_none()
        );
        assert!(
            status
                .application_endpoint(AppProperty::Flatpak, "Player")
                .is_none()
        );
    }

    #[test]
    fn port_selections_are_directional_and_require_a_complete_pair() {
        use PortSelection::*;
        let mut endpoint: Endpoint = serde_json::from_value(serde_json::json!({
            "node":"io", "name":"Interface", "kind":"input", "channels":64,
            "channel_names":["Vocal","Room"]
        }))
        .unwrap();
        assert_eq!(&endpoint_labels(Some(&endpoint), 0)[..2], ["Vocal", "Room"]);
        assert_eq!(
            Mono(4).wires(&endpoint, 2).unwrap(),
            [Wire { from: 4, to: 0 }, Wire { from: 4, to: 1 }]
        );
        assert_eq!(
            Pair(62).wires(&endpoint, 2).unwrap(),
            [Wire { from: 62, to: 0 }, Wire { from: 63, to: 1 }]
        );
        assert!(Pair(63).wires(&endpoint, 2).is_err());
        assert!(Pair(0).wires(&endpoint, 1).is_err());
        assert!(Mono(usize::MAX).wires(&endpoint, 2).is_err());
        endpoint.kind = EndpointKind::Output;
        assert_eq!(
            Pair(2).wires(&endpoint, 4).unwrap(),
            [Wire { from: 0, to: 2 }, Wire { from: 1, to: 3 }]
        );
        assert_eq!(
            Mono(3).wires(&endpoint, 4).unwrap(),
            [Wire { from: 0, to: 3 }]
        );
        let round_trip: Endpoint =
            serde_json::from_value(serde_json::to_value(&endpoint).unwrap()).unwrap();
        assert_eq!(round_trip, endpoint);
    }

    #[test]
    fn channel_names_follow_port_positions_and_keep_offline_wires_addressable() {
        let mut input: Endpoint = serde_json::from_value(serde_json::json!({
            "node": "test", "name": "Test Input", "kind": "input", "channels": 2
        }))
        .unwrap();
        assert_eq!(endpoint_labels(Some(&input), 0), ["Channel 1", "Channel 2"]);
        input.channel_positions = vec!["FR".into(), "FL".into()];
        assert_eq!(endpoint_labels(Some(&input), 3), ["R", "L", "Channel 3"]);
        input.channels = 1;
        input.channel_positions.clear();
        assert_eq!(endpoint_labels(Some(&input), 1), ["Mono"]);
        for (index, old, short) in [(0, "Left", "L"), (1, "Right", "R")] {
            assert_eq!(default_channel_name(index), short);
            assert_eq!(channel_label(index, old), short);
            assert_eq!(channel_label(index, short), short);
        }
        assert_eq!(channel_label(0, "Mono"), "Mono");
        assert_eq!(channel_label(2, "R"), "3 · R");
        assert_eq!(channel_label(0, "Presenter"), "1 · Presenter");
        assert_eq!(channel_label(2, "Channel 3"), "Ch 3");
        assert_eq!(endpoint_labels(None, 64).len(), 64);
    }
}
