//! Logical patch ports on a single virtual audio device. Channel indices are zero-based.
//!
//! Route the second stereo pair of a four-channel mix to headphones for cueing.
//!
//! ```
//! use tributary_sdk::model::{Config, Device, Monitor};
//! use tributary_sdk::routing::PatchPort;
//!
//! let mut mix = Device::new("Deck mix", 4);
//! let mut cue = Monitor::new("Cue", "headphones", mix.channels.len(), 2);
//! cue.wires.clear();
//! for (output, headphone) in [(2, 0), (3, 1)] {
//!     let input = PatchPort::Monitor(cue.id.clone(), headphone);
//!     let (_, wire) = PatchPort::Output(output).connection(&input).unwrap();
//!     cue.wires.push(wire);
//! }
//! mix.monitors.push(cue);
//! let config = Config { devices: vec![mix], ..Config::default() };
//! config.validate()?;
//! # Ok::<(), anyhow::Error>(())
//! ```

use crate::model::Wire;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortDirection {
    Input,
    Output,
}

impl fmt::Display for PortDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Input => "Input",
            Self::Output => "Output",
        })
    }
}

/// A source feeds a device input. A device output feeds a monitor.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum PatchPort {
    Source(String, u8),
    Input(u8),
    Output(u8),
    Monitor(String, u8),
}

impl PatchPort {
    pub fn direction(&self) -> PortDirection {
        match self {
            Self::Source(..) | Self::Output(_) => PortDirection::Output,
            Self::Input(_) | Self::Monitor(..) => PortDirection::Input,
        }
    }

    /// Return the owning route and its channel mapping for either drag direction.
    pub fn connection(&self, other: &Self) -> Option<(String, Wire)> {
        match (self, other) {
            (Self::Source(id, from), Self::Input(to))
            | (Self::Input(to), Self::Source(id, from))
            | (Self::Output(from), Self::Monitor(id, to))
            | (Self::Monitor(id, to), Self::Output(from)) => Some((
                id.clone(),
                Wire {
                    from: *from,
                    to: *to,
                },
            )),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_roles_agree_with_every_legal_connection_in_both_directions() {
        let ports = [
            PatchPort::Source("mic".into(), 3),
            PatchPort::Input(2),
            PatchPort::Output(1),
            PatchPort::Monitor("speakers".into(), 0),
        ];
        for (i, start) in ports.iter().enumerate() {
            for (j, end) in ports.iter().enumerate() {
                let expected = match (i.min(j), i.max(j)) {
                    (0, 1) => Some(("mic".into(), Wire { from: 3, to: 2 })),
                    (2, 3) => Some(("speakers".into(), Wire { from: 1, to: 0 })),
                    _ => None,
                };
                assert_eq!(start.connection(end), expected);
            }
        }
        assert_eq!(
            ports.each_ref().map(|p| p.direction().to_string()),
            ["Output", "Input", "Output", "Input"]
        );
    }
}
