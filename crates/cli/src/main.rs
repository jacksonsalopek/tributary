use anyhow::{Context, Result, bail};
use std::io::{self, Read};
use tributary_sdk::{
    Client, EndpointKind,
    model::{AppProperty, Config, Device, Monitor, Source, SourceKind, Wire},
};

mod loudness;

const HELP: &str = "tributaryctl <command>

  list | status | peaks | vu | watch-peaks HZ | watch-vu HZ | shortcuts | quick-mixer | export | import
  volume-up | volume-down | volume-up-fine | volume-down-fine | toggle-output-mute
  next-output | next-input | toggle-input-mute | mute-all-inputs
  pause-on-unplug true|false  (WirePlumber session)
  input-volume KEY PERCENT | input-mute KEY true|false
  balance app|stream|output KEY POSITION  (-1 left to +1 right, 0 center)
  spectrum KEY CHANNEL | output-spectrum OUTPUT CHANNEL [256|1024|4096 hann|blackman|rectangular]
  loudness OUTPUT SECONDS  (1–3600, JSON per measured second)
  eq-export OUTPUT | eq-import OUTPUT | eq-reset OUTPUT | eq-bypass-all true|false
  eq-design OUTPUT matched|classic|natural|linear-low|linear-medium|linear|linear-high
  eq-oversampling OUTPUT 1|2|4|8|default
  profile-capture route|pre|post KEY CHANNEL [WINDOWS]
  eq-fit OUTPUT RATE [BANDS [LIMIT_DB]]  (drawn profile JSON on stdin)
  eq-match OUTPUT RATE SOURCE.json REFERENCE.json [BANDS [LIMIT_DB]]
  dynamic OUTPUT BAND THRESHOLD_DB RANGE_DB ATTACK_MS RELEASE_MS | dynamic OUTPUT BAND off
  levels DEVICE_OR_ROUTE_KEY | output-levels OUTPUT | limit OUTPUT CEILING_DBFS|off
  create NAME [CHANNELS]
  rename DEVICE NAME | enable DEVICE | disable DEVICE | toggle DEVICE | delete DEVICE
  channels DEVICE LABEL LABEL [LABEL LABEL…]
  source DEVICE pass
  source DEVICE hardware NODE [mono CHANNEL | pair FIRST]
  source DEVICE device DEVICE
  source DEVICE app name|binary|flatpak VALUE
  monitor DEVICE NODE [mono CHANNEL | pair FIRST]
  remove-route DEVICE ROUTE
  control DEVICE ROUTE enable|disable|mute|unmute|toggle-mute|gain|capture-mute VALUE
  wire DEVICE ROUTE add|remove FROM TO
  preferences CHANNELS START_AT_LOGIN SHOW_TRAY

Device and route IDs are in export. A route is a source or monitor.
The hardware source selects an input device. A monitor selects an output device.
Cable and spectrum channel numbers start at 1. Spectrum keys are device IDs or DEVICE/ROUTE.
Import reads a versioned JSON configuration from standard input.";

fn selected_ports(
    args: &[&str],
    endpoint: Option<&tributary_sdk::Endpoint>,
    mix_channels: usize,
) -> Result<Option<Vec<Wire>>> {
    use tributary_sdk::channels::PortSelection;
    if args.is_empty() {
        return Ok(None);
    }
    let [kind, number] = args else {
        bail!("Expected mono CHANNEL or pair FIRST");
    };
    let index = number
        .parse::<usize>()?
        .checked_sub(1)
        .context("Port numbers start at 1")?;
    let selection = match *kind {
        "mono" => PortSelection::Mono(index),
        "pair" => PortSelection::Pair(index),
        _ => bail!("Choose mono or pair"),
    };
    Ok(Some(selection.wires(
        endpoint.context("Connect the device to select its ports")?,
        mix_channels,
    )?))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args.is_empty() || matches!(args[0], "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(());
    }
    if args == ["quick-mixer"] {
        use std::os::unix::process::CommandExt;
        let gui = std::env::current_exe()?.with_file_name("tributary");
        return Err(std::process::Command::new(gui).arg("--quick-mixer").exec())
            .context("Opening Quick Mixer");
    }
    let client = Client::connect().context("Connecting to the session bus")?;
    if let [id] = args.as_slice()
        && let Some(action) = tributary_sdk::shortcuts::PlaybackAction::from_id(id)
    {
        return action.apply(&client);
    }
    if let ["pause-on-unplug", value] = args.as_slice() {
        return client.set_pause_on_unplug(value.parse().context("Expected true or false")?);
    }
    if let ["input-volume", key, percent] = args.as_slice() {
        let percent = percent
            .parse()
            .context("Expected a desktop volume percentage")?;
        return client.set_input_volume(key, tributary_sdk::mixer::desktop_gain(percent));
    }
    if let ["input-mute", key, muted] = args.as_slice() {
        return client.set_input_mute(key, muted.parse().context("Expected true or false")?);
    }
    if let ["balance", kind, key, position] = args.as_slice() {
        let position = position
            .parse()
            .context("Balance requires a number between -1 and +1")?;
        return match *kind {
            "app" => client.set_app_balance(key, position),
            "stream" => client.set_stream_balance(key, position),
            "output" => client.set_output_balance(key, position),
            _ => bail!("Choose app, stream, or output"),
        };
    }
    if let ["loudness", output, seconds] = args.as_slice() {
        return loudness::measure(&client, output, seconds.parse()?);
    }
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
    if let ["output-spectrum", key, channel, size, window] = args.as_slice() {
        let channel = channel
            .parse::<u32>()?
            .checked_sub(1)
            .context("Channel numbers start at 1")?;
        let window = tributary_sdk::spectrum::WindowFunction::parse(window)?;
        let (pre, post) = client.analyze_output(key, channel, size.parse()?, window)?;
        println!("{}", serde_json::json!({ "pre": pre, "post": post }));
        return Ok(());
    }
    if let [command @ ("spectrum" | "output-spectrum"), key, channel] = args.as_slice() {
        let channel = channel
            .parse::<u32>()?
            .checked_sub(1)
            .context("Channel numbers start at 1")?;
        if *command == "output-spectrum" {
            let (pre, post) = client.output_spectrum(key, channel)?;
            println!("{}", serde_json::json!({ "pre": pre, "post": post }));
        } else {
            println!(
                "{}",
                serde_json::to_string(&client.spectrum(key, channel)?)?
            );
        }
        return Ok(());
    }
    if let ["output-levels", key] = args.as_slice() {
        println!("{}", serde_json::to_string(&client.output_levels(key)?)?);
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
    if let ["profile-capture", stage, key, channel, rest @ ..] = args.as_slice() {
        use tributary_sdk::mixer::matching::capture_profile;
        anyhow::ensure!(rest.len() <= 1, "{HELP}");
        let windows = rest.first().map(|v| v.parse()).transpose()?.unwrap_or(16);
        anyhow::ensure!((1..=128).contains(&windows), "Use 1–128 FFT windows");
        let channel = channel
            .parse::<u32>()?
            .checked_sub(1)
            .context("Channel numbers start at 1")?;
        let mut frames = Vec::with_capacity(windows);
        for _ in 0..windows {
            frames.push(match *stage {
                "route" => client.spectrum(key, channel)?,
                "pre" => client.output_spectrum(key, channel)?.0,
                "post" => client.output_spectrum(key, channel)?.1,
                _ => bail!("Expected route, pre or post"),
            });
        }
        println!("{}", serde_json::to_string(&capture_profile(&frames)?)?);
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
        ["dynamic", output, band, values @ ..] => {
            use tributary_sdk::mixer::{DynamicEq, EqChannel, FilterShape};
            let state = client.status()?.mixer.context("Mixer is unavailable")?;
            let target = state
                .outputs
                .iter()
                .find(|item| item.key == *output)
                .context("Unknown output")?;
            let mut eq = config.output_equalizer(output);
            let index = band
                .parse::<usize>()?
                .checked_sub(1)
                .context("Band numbers start at 1")?;
            let band = eq.bands.get_mut(index).context("Band does not exist")?;
            band.dynamic = match values {
                ["off"] => None,
                [threshold, range, attack, release] => {
                    anyhow::ensure!(
                        target.stereo_eq
                            && band.channel == EqChannel::Linked
                            && band.shape == FilterShape::Bell,
                        "Dynamics requires a linked bell on a stereo FL/FR output"
                    );
                    Some(DynamicEq {
                        threshold_db: threshold.parse()?,
                        range_db: range.parse()?,
                        attack_ms: attack.parse()?,
                        release_ms: release.parse()?,
                    })
                }
                _ => bail!("{HELP}"),
            };
            config.set_output_equalizer(output, eq);
        }
        ["export"] => {
            println!("{}", serde_json::to_string_pretty(config)?);
            return Ok(());
        }
        [command @ ("eq-fit" | "eq-match"), output, rate, rest @ ..] => {
            use tributary_sdk::mixer::matching::{Profile, fit_profile_for_eq};
            anyhow::ensure!(!output.is_empty(), "An output key is required");
            let read = |file: &str| -> Result<Profile> {
                Ok(serde_json::from_reader(
                    std::fs::File::open(file).with_context(|| format!("Opening {file}"))?,
                )?)
            };
            let (target, source, options) = if *command == "eq-match" {
                let [source, target, opts @ ..] = rest else {
                    bail!("{HELP}")
                };
                (read(target)?, Some(read(source)?), opts)
            } else {
                (serde_json::from_reader(io::stdin().lock())?, None, rest)
            };
            anyhow::ensure!(options.len() <= 2, "{HELP}");
            let bands = options.first().map(|s| s.parse()).transpose()?.unwrap_or(8);
            let limit = options
                .get(1)
                .map(|s| s.parse())
                .transpose()?
                .unwrap_or(12.);
            let fit = fit_profile_for_eq(
                &target,
                source.as_ref(),
                rate.parse()?,
                bands,
                limit,
                &config.output_equalizer(output),
            )?;
            config.set_output_equalizer(output, fit.equalizer.clone());
            client.replace(snapshot.revision, config)?;
            println!("{}", serde_json::to_string_pretty(&fit)?);
            return Ok(());
        }
        ["limit", key, "off"] => {
            config.output_limiters.remove(*key);
        }
        ["limit", key, db] => {
            config
                .output_limiters
                .insert((*key).to_owned(), db.parse()?);
        }
        ["eq-bypass-all", enabled] => config.bypass_output_processing = enabled.parse()?,
        ["eq-oversampling", output, factor] => {
            anyhow::ensure!(!output.is_empty(), "An output key is required");
            let mut eq = config.output_equalizer(output);
            eq.oversampling = match *factor {
                "default" => None,
                _ => {
                    anyhow::ensure!(
                        eq.design.linear_len().is_none(),
                        "Linear Phase always runs at 1×"
                    );
                    Some(
                        tributary_sdk::mixer::Oversampling::try_from(factor.parse::<u32>()?)
                            .map_err(anyhow::Error::msg)?,
                    )
                }
            };
            config.set_output_equalizer(output, eq);
        }
        ["eq-design", output, name] => {
            use tributary_sdk::mixer::EqDesign;
            anyhow::ensure!(!output.is_empty(), "An output key is required");
            let mut eq = config.output_equalizer(output);
            eq.design = match *name {
                "matched" => EqDesign::Matched,
                "classic" => EqDesign::Classic,
                "natural" => EqDesign::Natural,
                "linear" => EqDesign::Linear,
                "linear-high" => EqDesign::LinearHigh,
                "linear-low" => EqDesign::LinearLow,
                "linear-medium" => EqDesign::LinearMedium,
                _ => bail!(
                    "Choose matched, classic, natural, linear-low, linear-medium, linear or linear-high"
                ),
            };
            config.set_output_equalizer(output, eq);
        }
        ["eq-export", output] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&config.output_equalizer(output))?
            );
            return Ok(());
        }
        ["eq-import", output] => {
            anyhow::ensure!(!output.is_empty(), "An output key is required");
            let eq: tributary_sdk::mixer::Equalizer = serde_json::from_reader(io::stdin().lock())?;
            eq.validate()?;
            config.set_output_equalizer(output, eq);
        }
        ["eq-reset", output] => {
            config.set_output_preset(output, tributary_sdk::mixer::EqPreset::Flat)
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
            let mut wires = None;
            let (name, kind, count) = match rest {
                ["pass"] => ("Pass-Thru".to_owned(), SourceKind::PassThru, 64),
                ["hardware", node, selection @ ..] => {
                    if let Some(source) = tributary_sdk::mixer::virtual_input_id(node) {
                        bail!("Use source {id} device {source} to connect a virtual mix");
                    }
                    let status = client.status()?;
                    let endpoint = status.endpoint(EndpointKind::Input, node);
                    wires =
                        selected_ports(selection, endpoint, device(config, id)?.channels.len())?;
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
            let mut route = Source::new(name, kind, count, device.channels.len());
            if let Some(wires) = wires {
                route.wires = wires;
            }
            let route_id = route.id.clone();
            device.sources.push(route);
            client.replace(snapshot.revision, config)?;
            println!("{route_id}");
            return Ok(());
        }
        ["monitor", id, node, selection @ ..] => {
            if let Some(target) = tributary_sdk::mixer::virtual_output_id(node) {
                bail!("Use source {target} device {id} to connect a virtual mix");
            }
            let device = device(config, id)?;
            let status = client.status()?;
            let endpoint = status.endpoint(EndpointKind::Output, node);
            let mut monitor = Monitor::new(
                endpoint.map_or(*node, |output| output.name.as_str()),
                *node,
                device.channels.len(),
                endpoint.map_or(0, |output| output.channels),
            );
            if let Some(wires) = selected_ports(selection, endpoint, device.channels.len())? {
                monitor.wires = wires;
            }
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
