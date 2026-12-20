//! Text-relative spacing follows the user's type scale. Pointer targets and
//! hardware-style geometry use logical pixels, as do their hit tests.
use gpui::{FontWeight, Pixels, Rems, px};

pub(crate) const TIGHT: Rems = Rems(0.25);
pub(crate) const GAP: Rems = Rems(0.5);
pub(crate) const INSET: Rems = Rems(0.75);
pub(crate) const CONTROL_RADIUS: Rems = Rems(0.375);
pub(crate) const PANEL_RADIUS: Rems = Rems(0.5);
pub(crate) const CONTROL: Pixels = px(30.);
pub(crate) const GLYPH: Pixels = px(16.);
pub(crate) const HEADING: FontWeight = FontWeight::SEMIBOLD;
pub(crate) const LABEL: FontWeight = FontWeight::MEDIUM;
