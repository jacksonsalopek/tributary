use anyhow::{Context, Result, bail};
use std::io::{self, Read};
use tributary_sdk::{
    Client, EndpointKind,
    model::{AppProperty, Config, Device, Monitor, Source, SourceKind, Wire},
};

const HELP: &str = "tributaryctl <command>

  list | status | peaks | vu | watch-peaks HZ | watch-vu HZ | shortcuts | export | import
  spectrum KEY CHANNEL
  levels DEVICE_OR_ROUTE_KEY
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

Device and route IDs are in export. A route is a source or monitor.
The hardware source selects an input device. A monitor selects an output device.
Cable and spectrum channel numbers start at 1. Spectrum keys are device IDs or DEVICE/ROUTE.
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
    if let ["spectrum", key, channel] = args.as_slice() {
        let channel = channel
            .parse::<u32>()?
            .checked_sub(1)
            .context("Channel numbers start at 1")?;
        println!(
            "{}",
            serde_json::to_string(&client.spectrum(key, channel)?)?
        );
        return Ok(());
    }
    if let ["levels", key] = args.as_slice() {
        let block = client.fast_meter(*key)?.read()?;
        println!("{}", serde_json::to_string(&block)?);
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
                    let status = client.status()?;
                    let endpoint = status.endpoint(EndpointKind::Input, node);
                    let (name, count) = endpoint
                        .map_or_else(|| ((*node).to_owned(), 0), |e| (e.name.clone(), e.channels));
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
                        .application_endpoint(property, value)
                        .map_or(0, |endpoint| endpoint.channels);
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
            let endpoint = status.endpoint(EndpointKind::Output, node);
            let monitor = Monitor::new(
                endpoint.map_or(*node, |output| output.name.as_str()),
                *node,
                device.channels.len(),
                endpoint.map_or(0, |output| output.channels),
            );
            let route_id = monitor.id.clone();
            device.monitors.push(monitor);
            client.replace(snapshot.revision, config)?;
            println!("{route_id}");
            return Ok(());
        }
        ["remove-route", id, route] => {
            let device = device(config, id)?;
            anyhow::ensure!(device.remove_route(route), "Unknown route");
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
            let (controls, _) = device(config, id)?
                .route_mut(route)
                .context("Unknown route")?;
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
            let (_, wires) = device(config, id)?
                .route_mut(route)
                .context("Unknown route")?;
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
        .device_mut(id)
        .with_context(|| format!("Unknown device {id}"))
}
