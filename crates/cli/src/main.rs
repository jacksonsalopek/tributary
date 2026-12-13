use anyhow::{Context, Result, bail};
use std::io::{self, Read};
use tributary_sdk::{
    Client, EndpointKind,
    model::{AppProperty, Config, Controls, Device, Monitor, Source, SourceKind, Wire, identity},
    new_id,
};

const HELP: &str = "tributaryctl <command>

  list | status | peaks | vu | watch-peaks HZ | watch-vu HZ | shortcuts | export | import
  create NAME [CHANNELS]
  rename DEVICE NAME | enable DEVICE | disable DEVICE | toggle DEVICE | delete DEVICE
  channels DEVICE LABEL LABEL [LABEL LABEL…]
  source DEVICE pass
  source DEVICE hardware NODE
  source DEVICE device DEVICE
  source DEVICE app name|binary|flatpak VALUE
  monitor DEVICE NODE
  remove-route DEVICE ROUTE
  control DEVICE ROUTE enable|disable|mute|unmute|toggle-mute|gain|capture-mute VALUE
  wire DEVICE ROUTE add|remove FROM TO
  preferences CHANNELS START_AT_LOGIN SHOW_TRAY

Device and route IDs are in export. Wire channel numbers start at 1.
Import reads a versioned JSON configuration from standard input.";

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args.is_empty() || matches!(args[0], "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let client = Client::connect().context("Connecting to the session bus")?;
    if args == ["shortcuts"] {
        return client.configure_shortcuts();
    }
    if args == ["status"] {
        println!("{}", serde_json::to_string_pretty(&client.status()?)?);
        return Ok(());
    }
    if let [command @ ("watch-peaks" | "watch-vu"), rate] = args.as_slice() {
        use tributary_sdk::metering::MeterKind;
        let kind = if *command == "watch-peaks" {
            MeterKind::Peak
        } else {
            MeterKind::Vu
        };
        let mut stdout = io::stdout().lock();
        for frame in client.watch_meters(kind, rate.parse()?)? {
            use io::Write;
            serde_json::to_writer(&mut stdout, &frame?)?;
            writeln!(stdout)?;
        }
        return Ok(());
    }
    if args == ["vu"] {
        println!("{}", serde_json::to_string_pretty(&client.vu_levels()?)?);
        return Ok(());
    }
    if args == ["peaks"] {
        println!("{}", serde_json::to_string_pretty(&client.peaks()?)?);
        return Ok(());
    }
    let mut snapshot = client.snapshot().context("Contacting tributaryd")?;
    let config = &mut snapshot.config;
    match args.as_slice() {
        ["list"] => {
            for device in &config.devices {
                println!(
                    "{}\t{}\t{}\t{}",
                    device.id,
                    device.name,
                    device.channels.len(),
                    if device.enabled { "on" } else { "off" }
                );
            }
            return Ok(());
        }
        ["export"] => {
            println!("{}", serde_json::to_string_pretty(config)?);
            return Ok(());
        }
        ["import"] => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            *config = serde_json::from_str(&input)?;
        }
        ["create", name] | ["create", name, _] => {
            let channels = args
                .get(2)
                .map(|count| count.parse())
                .transpose()?
                .unwrap_or(usize::from(config.preferences.default_channels));
            anyhow::ensure!(
                (2..=64).contains(&channels),
                "Channel count must be between 2 and 64"
            );
            let device = Device::new(*name, channels);
            let id = device.id.clone();
            config.devices.push(device);
            client.replace(snapshot.revision, config)?;
            println!("{id}");
            return Ok(());
        }
        ["delete", id] => {
            device(config, id)?;
            config.remove_device(id);
        }
        ["preferences", count, startup, tray] => {
            config.preferences.default_channels = count.parse()?;
            config.preferences.start_at_login = startup.parse()?;
            config.preferences.show_tray = tray.parse()?;
        }
        ["channels", id, names @ ..] => {
            device(config, id)?;
            config.set_channels(id, names.iter().copied().map(String::from).collect());
        }
        ["toggle", id] => {
            let device = device(config, id)?;
            device.enabled = !device.enabled;
        }
        ["rename", id, name] => device(config, id)?.name = (*name).into(),
        [mode @ ("enable" | "disable"), id] => device(config, id)?.enabled = *mode == "enable",
        ["source", id, rest @ ..] => {
            let (name, kind, count) = match rest {
                ["pass"] => ("Pass-Thru".to_owned(), SourceKind::PassThru, 64),
                ["hardware", node] => {
                    let endpoint = client
                        .status()?
                        .endpoints
                        .into_iter()
                        .find(|e| e.kind == EndpointKind::Input && e.node == *node);
                    let (name, count) =
                        endpoint.map_or_else(|| ((*node).to_owned(), 0), |e| (e.name, e.channels));
                    (
                        name,
                        SourceKind::Hardware {
                            node: (*node).into(),
                        },
                        count,
                    )
                }
                ["device", source] => {
                    let upstream = device(config, source)?;
                    (
                        upstream.name.clone(),
                        SourceKind::Device {
                            device: (*source).into(),
                        },
                        upstream.channels.len(),
                    )
                }
                ["app", property, value] => {
                    let property = match *property {
                        "name" => AppProperty::Name,
                        "binary" => AppProperty::Binary,
                        "flatpak" => AppProperty::Flatpak,
                        _ => bail!("Expected name, binary, or flatpak"),
                    };
                    let channels = client
                        .status()?
                        .endpoints
                        .into_iter()
                        .filter(|endpoint| {
                            endpoint.kind == EndpointKind::Application
                                && endpoint
                                    .property
                                    .is_some_and(|key| key.key() == property.key())
                                && endpoint.value.as_deref() == Some(*value)
                        })
                        .map(|endpoint| endpoint.channels)
                        .max()
                        .unwrap_or(0);
                    (
                        (*value).to_owned(),
                        SourceKind::Application {
                            property,
                            value: (*value).into(),
                            mute_when_capturing: true,
                        },
                        channels,
                    )
                }
                _ => bail!("{HELP}"),
            };
            let device = device(config, id)?;
            let route = Source::new(name, kind, count, device.channels.len());
            let route_id = route.id.clone();
            device.sources.push(route);
            client.replace(snapshot.revision, config)?;
            println!("{route_id}");
            return Ok(());
        }
        ["monitor", id, node] => {
            let device = device(config, id)?;
            let status = client.status()?;
            let endpoint = status
                .endpoints
                .iter()
                .find(|endpoint| endpoint.node == *node);
            let monitor = Monitor {
                id: new_id(),
                name: endpoint.map_or(*node, |endpoint| &endpoint.name).into(),
                node: (*node).into(),
                controls: Controls::default(),
                wires: identity(
                    endpoint
                        .map_or(2, |endpoint| endpoint.channels)
                        .min(device.channels.len()),
                ),
            };
            let route_id = monitor.id.clone();
            device.monitors.push(monitor);
            client.replace(snapshot.revision, config)?;
            println!("{route_id}");
            return Ok(());
        }
        ["remove-route", id, route] => {
            let device = device(config, id)?;
            find_route(device, route)?;
            device.sources.retain(|item| &item.id != route);
            device.monitors.retain(|item| &item.id != route);
        }
        ["control", id, route, "capture-mute", value] => {
            let source = device(config, id)?
                .sources
                .iter_mut()
                .find(|source| &source.id == route)
                .context("Unknown source")?;
            let SourceKind::Application {
                mute_when_capturing,
                ..
            } = &mut source.kind
            else {
                bail!("Expected an application source");
            };
            *mute_when_capturing = value.parse()?;
        }
        ["control", id, route, action, value @ ..] => {
            let (controls, _) = find_route(device(config, id)?, route)?;
            match (*action, value) {
                ("enable", []) => controls.enabled = true,
                ("disable", []) => controls.enabled = false,
                ("toggle-mute", []) => controls.mute = !controls.mute,
                ("mute", []) => controls.mute = true,
                ("unmute", []) => controls.mute = false,
                ("gain", [gain]) => controls.gain = gain.parse()?,
                _ => bail!("{HELP}"),
            }
        }
        ["wire", id, route, action, from, to] => {
            let (_, wires) = find_route(device(config, id)?, route)?;
            let channel = |value: &str| -> Result<u8> {
                value
                    .parse::<u8>()?
                    .checked_sub(1)
                    .context("Channel numbering starts at 1")
            };
            let wire = Wire {
                from: channel(from)?,
                to: channel(to)?,
            };
            match *action {
                "add" if !wires.contains(&wire) => wires.push(wire),
                "add" => {}
                "remove" => wires.retain(|item| *item != wire),
                _ => bail!("{HELP}"),
            }
        }
        _ => bail!("{HELP}"),
    }
    client.replace(snapshot.revision, config)?;
    Ok(())
}

fn device<'a>(config: &'a mut Config, id: &str) -> Result<&'a mut Device> {
    config
        .devices
        .iter_mut()
        .find(|device| device.id == id)
        .with_context(|| format!("Unknown device {id}"))
}

fn find_route<'a>(
    device: &'a mut Device,
    id: &str,
) -> Result<(&'a mut Controls, &'a mut Vec<Wire>)> {
    if let Some(source) = device.sources.iter_mut().find(|source| source.id == id) {
        return Ok((&mut source.controls, &mut source.wires));
    }
    let monitor = device
        .monitors
        .iter_mut()
        .find(|monitor| monitor.id == id)
        .context("Unknown route")?;
    Ok((&mut monitor.controls, &mut monitor.wires))
}
