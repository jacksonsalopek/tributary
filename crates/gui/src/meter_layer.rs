//! Present all visible meters on one display-frame callback. The editor lays out
//! their anchors only when it changes. Its cached scene and hitboxes can then
//! be reused while the meter layer paints intermediate frames.
mod gradient;

use crate::{
    View,
    meter_motion::{Motion, fraction},
    theme::palette,
};
use gpui::{
    AnyView, App, Bounds, ContentMask, Context, Entity, Pixels, Render, StyleRefinement, Window,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, Instant},
};
use tributary_sdk::{
    Status,
    metering::{VuLevels, channels},
};

fn presentation_interval(publication: Duration, block_ns: Option<&u64>) -> Duration {
    // Publications can repeat a block while a coarse PipeWire graph is running.
    // An exceptionally large block should still settle promptly after audio stops.
    let block = Duration::from_nanos(block_ns.copied().unwrap_or_default());
    publication.max(block.min(Duration::from_millis(40)))
}

#[derive(Default, Clone)]
pub(super) struct MeterTracks(Rc<RefCell<BTreeMap<(String, usize), Track>>>);

struct Track {
    placement: Option<(Bounds<Pixels>, ContentMask<Pixels>)>,
    motion: Motion,
}

impl MeterTracks {
    pub(super) fn begin_layout(&self) {
        for track in self.0.borrow_mut().values_mut() {
            track.placement = None;
        }
    }

    pub(super) fn update_levels(
        &self,
        levels: &VuLevels,
        publication: Duration,
        status: &Status,
    ) -> bool {
        let now = Instant::now();
        let mut changed = false;
        for ((key, channel), track) in self.0.borrow_mut().iter_mut() {
            let amplitude = channels(levels, key)
                .get(*channel)
                .copied()
                .unwrap_or_default();
            let interval = presentation_interval(publication, status.meter_block_ns.get(key));
            changed |= track
                .motion
                .change_target(now, fraction(amplitude), interval);
        }
        changed
    }

    pub(super) fn anchor(
        &self,
        key: &str,
        channel: usize,
        amplitude: f32,
        live: bool,
    ) -> impl IntoElement + use<> {
        let tracks = self.clone();
        let id = (key.to_owned(), channel);
        let target = fraction(amplitude);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if !live {
                    paint_meter(bounds, target, window, cx);
                    return;
                }
                let mask = window.content_mask();
                if bounds.intersect(&mask.bounds).is_empty() {
                    return;
                }
                let now = Instant::now();
                let mut tracks = tracks.0.borrow_mut();
                let track = tracks.entry(id).or_insert_with(|| Track {
                    placement: None,
                    motion: Motion::new(target, now),
                });

                track.placement = Some((bounds, mask));
            },
        )
        .h(px(7.))
        .flex_1()
        .min_w_0()
    }
}

pub(super) struct MeterLayer(pub(super) MeterTracks);

impl Render for MeterLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tracks = self.0.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let now = Instant::now();
                let mut animating = false;
                tracks.0.borrow_mut().retain(|_, track| {
                    let Some((bounds, mask)) = &track.placement else {
                        return false;
                    };
                    window.with_content_mask(Some(mask.clone()), |window| {
                        paint_meter(*bounds, track.motion.sample(now), window, cx);
                    });
                    animating |= track.motion.animating(now);
                    true
                });
                if animating {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

fn paint_meter(bounds: Bounds<Pixels>, fraction: f32, window: &mut Window, cx: &mut App) {
    let theme = palette();
    window.paint_quad(fill(bounds, rgb(theme.control)).corner_radii(px(2.)));
    if fraction > 0. {
        let bar = Bounds::new(
            bounds.origin,
            size(bounds.size.width * fraction, bounds.size.height),
        );
        let painted = theme.meter_gradient.is_some_and(|gradient| {
            gradient::paint(gradient, bounds, bar, theme.control, window, cx).is_ok()
        });
        if !painted {
            window.paint_quad(fill(bar, rgb(theme.meter_fill)).corner_radii(px(2.)));
        }
    }
    let nominal = point(bounds.left() + bounds.size.width * 0.7, bounds.top());
    window.paint_quad(fill(
        Bounds::new(nominal, size(px(1.), bounds.size.height)),
        rgb(theme.muted),
    ));
}

pub(super) struct WindowRoot {
    pub(super) editor: Entity<View>,
    pub(super) meters: Entity<MeterLayer>,
}

impl Render for WindowRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(
                AnyView::from(self.editor.clone()).cached(StyleRefinement::default().size_full()),
            )
            .child(self.meters.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_follows_fresh_audio_with_a_bounded_settling_time() {
        let poll = Duration::from_secs_f64(1. / 120.);
        let block = |frames: f64| Duration::from_secs_f64(frames / 48000.);
        for frames in [256., 512., 1024.] {
            let quantum = block(frames);
            assert_eq!(
                presentation_interval(poll, Some(&(quantum.as_nanos() as u64))),
                poll.max(quantum)
            );
        }
        assert_eq!(presentation_interval(poll, None), poll);
        assert_eq!(presentation_interval(poll, Some(&0)), poll);
        assert_eq!(
            presentation_interval(poll, Some(&u64::MAX)),
            Duration::from_millis(40)
        );
    }
}
