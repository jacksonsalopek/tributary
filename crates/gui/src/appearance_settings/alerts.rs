use super::*;
use crate::mixer::{ChannelMenu, Destination};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tributary_sdk::{mixer::SYSTEM_SOUNDS, model::Config};

pub(super) struct Preview(Arc<AtomicBool>);

impl Drop for Preview {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn chime() -> Vec<f32> {
    // Leave time for the new notification stream's level and output to
    // settle before a short pair of soft, independently enveloped notes.
    let mut pcm = vec![0.; 48_000 * 3];
    for (start, frequency) in [(16800, 660.), (27360, 880.)] {
        for i in 0..24000 {
            let t = i as f32 / 48000.;
            let envelope = (t * 100.).min(1.) * (-11. * t).exp() * ((0.5 - t) * 40.).min(1.);
            let value = 0.08 * envelope * (std::f32::consts::TAU * frequency * t).sin();
            let index = (start + i) * 2;
            pcm[index] += value;
            pcm[index + 1] += value;
        }
    }
    pcm
}

fn preview(v: &mut View, _: &mut Window, cx: &mut Context<View>) {
    let Some(Dialog::Settings(settings)) = &mut v.dialog else {
        return;
    };
    if settings.preview.take().is_some() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    settings.preview = Some(Preview(stop.clone()));
    let runner = stop.clone();
    let playback = cx.background_executor().spawn(async move {
        tributary_monitor::play_notification(&chime(), 48000, || runner.load(Ordering::Acquire))
    });
    cx.spawn(async move |view, cx| {
        let result = playback.await;
        let _ = view.update(cx, |v, cx| {
            if let Some(Dialog::Settings(settings)) = &mut v.dialog
                && settings
                    .preview
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&p.0, &stop))
            {
                settings.preview = None;
                if result.is_err() {
                    v.notice(
                        "Couldn’t play the preview. Check the selected output.",
                        None,
                    );
                }
                cx.notify();
            }
        });
    })
    .detach();
}

impl Settings {
    pub(super) fn system_sounds(&self, view: &View, cfg: &Config, cx: &Context<View>) -> Div {
        let prefs = cfg.system_sounds;
        let header = setting_row(
            "System Sounds",
            Some("Group notification and event streams"),
        )
        .child(switch(
            "group-alerts",
            prefs.grouped,
            "Group system sounds",
            true,
            cx,
            |v, _, _| {
                if let Some(Dialog::Settings(s)) = &mut v.dialog {
                    s.preview = None;
                }
                v.commit(|c| c.system_sounds.grouped = !c.system_sounds.grouped, None);
            },
        ));
        let mut panel = column().gap_1().child(header);
        if !prefs.grouped {
            return panel;
        }
        let levels = [
            ("alert-auto", "App", None),
            ("alert-25", "25%", Some(25)),
            ("alert-50", "50%", Some(50)),
            ("alert-75", "75%", Some(75)),
            ("alert-100", "100%", Some(100)),
        ];
        let starting = row()
            .justify_between()
            .child(setting_label("Starting volume"));
        let starting = if prefs.mute_new && self.preview.is_none() {
            starting.child(subdued("Muted").text_xs().py_2())
        } else {
            let label = if self.preview.is_some() {
                "Stop"
            } else {
                "Preview"
            };
            starting.child(controls::button("alert-preview", label, cx, preview))
        };
        let choices = levels.into_iter().map(|(id, label, percent)| {
            segment(
                id,
                label,
                prefs.starting_percent == percent,
                cx,
                move |v, _, _| {
                    v.commit(|c| c.system_sounds.starting_percent = percent, None);
                },
            )
        });
        let mute = switch(
            "mute-alerts",
            prefs.mute_new,
            "Start new alerts muted",
            true,
            cx,
            |v, _, _| {
                if let Some(Dialog::Settings(s)) = &mut v.dialog {
                    s.preview = None;
                }
                v.commit(
                    |c| c.system_sounds.mute_new = !c.system_sounds.mute_new,
                    None,
                );
            },
        );
        let exclude = switch(
            "exclude-alerts",
            prefs.exclude_from_app_sources,
            "Skip separate alerts in virtual app mixes",
            true,
            cx,
            |v, _, _| {
                v.commit(
                    |c| {
                        c.system_sounds.exclude_from_app_sources =
                            !c.system_sounds.exclude_from_app_sources
                    },
                    None,
                );
            },
        );
        let help = "Alerts mixed into ordinary app playback can’t be separated. Recording an entire output still includes its alerts.";
        panel = panel
            .child(starting)
            .child(segments().children(choices))
            .child(setting_row("Mute new alerts", None).child(mute))
            .child(setting_row("Exclude from app sources", None).child(exclude))
            .child(subdued(help).text_xs());
        if let Some(mixer) = &view.state.status.mixer {
            panel = panel.child(
                view.destination_choices(
                    Destination::Application(SYSTEM_SOUNDS),
                    cfg.application_outputs
                        .get(SYSTEM_SOUNDS)
                        .map(String::as_str),
                    &mixer.outputs,
                    cx,
                ),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alert_preview_is_quiet_stereo_with_leading_silence() {
        let pcm = chime();
        assert_eq!(pcm.len(), 144000);
        assert!(pcm[..33600].iter().all(|x| *x == 0.));
        assert!(pcm.chunks_exact(2).all(|f| f[0] == f[1]));
        assert!((0.06..0.1).contains(&pcm.into_iter().map(f32::abs).fold(0., f32::max)));
    }
}
