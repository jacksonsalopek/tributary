//! Channel labels shared by audio editors and device inspectors.

use crate::Endpoint;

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
            let position = endpoint
                .and_then(|item| item.channel_positions.get(index))
                .map(String::as_str);
            match position {
                Some("FL") => "L".into(),
                Some("FR") => "R".into(),
                Some("MONO") => "Mono".into(),
                None | Some("") if count == 1 && index == 0 => "Mono".into(),
                _ => format!("Channel {}", index + 1),
            }
        })
        .collect()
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
