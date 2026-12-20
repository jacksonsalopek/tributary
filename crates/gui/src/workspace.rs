//! Only the owning window allocates its render layers, scroll handles and
//! preference tasks. Windows never switch pane types after construction.
use crate::{
    View, Workspace, equalizer, layout,
    meter_layer::{MeterLayer, MeterTracks},
    mixer, sidebar,
};
use gpui::{Context, Entity, prelude::*};
use tributary_sdk::metering::VuLevels;

pub(super) enum Pane {
    Mixer(Box<Mixing>),
    Routing(Box<Patching>),
}

pub(super) struct Mixing {
    pub(super) console_scroll: gpui::ScrollHandle,
    pub(super) mixer_split: mixer::MixerSplit,
    pub(super) running_apps: Vec<mixer::running::App>,
    _running_task: gpui::Task<()>,
    pub(super) expanded_playback_app: Option<String>,
    pub(super) eq: equalizer::Editor,
    pub(super) eq_curves: Entity<equalizer::CurveLayer>,
    pub(super) output_spectrum: Entity<equalizer::SpectrumLayer>,
    pub(super) output_vu: Entity<equalizer::OutputVu>,
    pub(super) output_levels: Entity<equalizer::LevelPanel>,
    pub(super) level_details: Entity<equalizer::LevelDetails>,
}

pub(super) struct Patching {
    pub(super) meter_task: Option<gpui::Task<()>>,
    pub(super) levels: VuLevels,
    pub(super) meter_tracks: MeterTracks,
    pub(super) meter_layer: Entity<MeterLayer>,
    pub(super) workspace_scroll: gpui::ScrollHandle,
    pub(super) source_column: layout::RouteColumn,
    pub(super) monitor_column: layout::RouteColumn,
    pub(super) sidebar: sidebar::Sidebar,
}

impl Pane {
    pub fn new(kind: Workspace, cx: &mut Context<View>) -> Self {
        match kind {
            Workspace::Mixer => {
                let running_task = {
                    let (sender, receiver) = async_channel::bounded(1);
                    let running = cx.background_spawn(mixer::running::watch(
                        sender,
                        cx.compositor_name() == "Wayland",
                    ));
                    cx.spawn(async move |view, cx| {
                        let _running = running;
                        while let Ok(apps) = receiver.recv().await {
                            if view
                                .update(cx, |this, cx| {
                                    this.pane.mix_mut().running_apps = apps;
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                };
                let output_levels = cx.new(|_| equalizer::LevelPanel::default());
                Self::Mixer(Box::new(Mixing {
                    console_scroll: gpui::ScrollHandle::new(),
                    mixer_split: mixer::MixerSplit::new(cx),
                    running_apps: Vec::new(),
                    _running_task: running_task,
                    expanded_playback_app: None,
                    eq: Default::default(),
                    eq_curves: cx.new(|_| Default::default()),
                    output_spectrum: cx.new(|_| Default::default()),
                    output_vu: cx.new(|_| Default::default()),
                    level_details: cx
                        .new(|cx| equalizer::LevelDetails::new(output_levels.clone(), cx)),
                    output_levels,
                }))
            }
            Workspace::Routing => {
                let meter_tracks = MeterTracks::default();
                let meter_layer = cx.new(|_| MeterLayer(meter_tracks.clone()));
                Self::Routing(Box::new(Patching {
                    meter_task: None,
                    levels: VuLevels::new(),
                    meter_tracks,
                    meter_layer,
                    workspace_scroll: Default::default(),
                    source_column: Default::default(),
                    monitor_column: Default::default(),
                    sidebar: sidebar::Sidebar::new(cx),
                }))
            }
        }
    }

    pub fn kind(&self) -> Workspace {
        match self {
            Self::Mixer(_) => Workspace::Mixer,
            Self::Routing(_) => Workspace::Routing,
        }
    }

    pub fn meters(&self) -> Option<Entity<MeterLayer>> {
        match self {
            Self::Mixer(_) => None,
            Self::Routing(r) => Some(r.meter_layer.clone()),
        }
    }

    pub fn dragging(&self) -> bool {
        match self {
            Self::Mixer(m) => m.eq.dragging() || m.mixer_split.resizing(),
            Self::Routing(r) => r.sidebar.resizing(),
        }
    }

    // Called only by the corresponding workspace's renderers and listeners.
    pub fn eq(&self) -> &equalizer::Editor {
        &self.mix().eq
    }
    pub fn eq_mut(&mut self) -> &mut equalizer::Editor {
        &mut self.mix_mut().eq
    }

    pub fn mix(&self) -> &Mixing {
        let Self::Mixer(m) = self else {
            unreachable!("Mixer listener in Routing")
        };
        m
    }
    pub fn mix_mut(&mut self) -> &mut Mixing {
        let Self::Mixer(m) = self else {
            unreachable!("Mixer listener in Routing")
        };
        m
    }
    pub fn patch(&self) -> &Patching {
        let Self::Routing(r) = self else {
            unreachable!("Routing listener in Mixer")
        };
        r
    }
    pub fn patch_mut(&mut self) -> &mut Patching {
        let Self::Routing(r) = self else {
            unreachable!("Routing listener in Mixer")
        };
        r
    }
}
