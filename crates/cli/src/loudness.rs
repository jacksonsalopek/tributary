//! Finite measurements using the same native output monitor as Mixer.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    io::{self, Write},
    time::{Duration, Instant},
};
use tributary_monitor::loudness::{self, Reading};
use tributary_sdk::{Client, EndpointKind};

fn positions(client: &Client, output: &str) -> Result<Vec<String>> {
    let status = client.status()?;
    ensure!(
        status
            .mixer
            .as_ref()
            .is_some_and(|m| m.outputs.iter().any(|o| o.key == output)),
        "Output {output} is unavailable"
    );
    let ep = status
        .endpoint(EndpointKind::Output, output)
        .context("Output ports unavailable")?;
    ensure!(
        ep.channel_positions.len() == ep.channels,
        "Output channel positions unavailable"
    );
    Ok(ep.channel_positions.clone())
}

pub fn measure(client: &Client, output: &str, seconds: u64) -> Result<()> {
    ensure!(
        (1..=3600).contains(&seconds),
        "Duration must be 1–3600 seconds"
    );
    let labels = positions(client, output)?;
    let deadline = Instant::now() + Duration::from_secs(seconds + 5);
    let mut stdout = io::stdout().lock();
    loudness::measure(
        output,
        &labels,
        || {
            ensure!(
                Instant::now() < deadline,
                "No continuous {seconds}-second monitor program arrived within the capture timeout"
            );
            Ok(true)
        },
        |segment, reading| {
            let done = reading.frames == seconds * u64::from(reading.sample_rate);
            ensure!(
                positions(client, output)? == labels,
                "Output channel layout changed. Start a new measurement"
            );
            #[derive(Serialize)]
            struct Report<'a> {
                output: &'a str,
                channels: &'a [String],
                segment: u64,
                #[serde(flatten)]
                reading: Reading,
            }
            serde_json::to_writer(
                &mut stdout,
                &Report {
                    output,
                    channels: &labels,
                    segment,
                    reading,
                },
            )?;
            writeln!(stdout)?;
            stdout.flush()?;
            Ok(!done)
        },
    )
}
