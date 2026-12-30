use tributary_sdk::AsyncRouterProxy;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Playback {
    Application(String),
    Stream(String),
    Output(String),
    Input(String),
}

impl Playback {
    pub(crate) fn gain(&self, status: &tributary_sdk::Status) -> Option<f32> {
        let mixer = status.mixer.as_ref()?;
        match self {
            Self::Application(key) => mixer
                .applications
                .iter()
                .find(|a| &a.key == key)
                .map(|a| a.gain),
            Self::Stream(key) => mixer
                .applications
                .iter()
                .flat_map(|a| &a.streams)
                .find(|s| &s.key == key)
                .map(|s| s.gain),
            Self::Input(key) => mixer.inputs.iter().find(|i| &i.key == key)?.gain,
            Self::Output(key) => {
                mixer
                    .outputs
                    .iter()
                    .find(|o| &o.key == key && mixer.selected_output.as_ref() == Some(key))?
                    .gain
            }
        }
    }

    pub(crate) fn has_balance(&self, state: &super::State) -> bool {
        let Some(m) = &state.status.mixer else {
            return false;
        };
        match self {
            Self::Input(_) => false,
            Self::Output(key) => {
                m.selected_output.as_ref() == Some(key)
                    && m.outputs
                        .iter()
                        .any(|o| &o.key == key && o.balance.is_some())
            }
            Self::Application(key) => m
                .applications
                .iter()
                .any(|a| &a.key == key && a.streams.iter().any(|s| s.balance.is_some())),
            Self::Stream(key) => m
                .applications
                .iter()
                .flat_map(|a| &a.streams)
                .any(|s| &s.key == key && s.balance.is_some()),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Command {
    Gain(Playback, f32),
    Mute(Playback, bool),
    MuteAllInputs,
    UnmuteInputs(Vec<String>),
    PauseOnUnplug(bool),
    Balance(Playback, f32),
    Route(String, Option<String>),
    Select { key: String, input: bool },
}

impl Command {
    pub(super) fn recovery(&self, error: &str) -> &'static str {
        if error.contains("AccessDenied") || error.contains("Permission denied") {
            return "Audio control was denied. Check audio permissions in the desktop settings.";
        }
        if error.contains("ended") {
            return "Playback ended. Start the app’s audio again to adjust it.";
        }
        match self {
            Self::Select { input: true, .. } => {
                "Input didn’t switch. Check the connection or choose another input."
            }
            Self::Select { input: false, .. } => "Output didn’t switch. Choose a connected output.",
            Self::Route(..) => {
                "Stream didn’t move. Check its output in the app or choose Automatic."
            }
            Self::Balance(..) => {
                "Balance didn’t change. Check that stereo playback is active above zero."
            }
            Self::MuteAllInputs => {
                "Some inputs may still be live. Check microphone mute in the input picker."
            }
            Self::UnmuteInputs(_) => {
                "Some inputs may still be muted. Check microphone mute in the input picker."
            }
            Self::PauseOnUnplug(_) => {
                "Pause on unplug didn’t change. Check the desktop audio settings."
            }
            Self::Mute(..) => "Mute didn’t change. Check the device or app’s own mute control.",
            Self::Gain(..) => "Volume didn’t change. Check the device or app’s own volume control.",
        }
    }

    pub(super) async fn apply(&self, proxy: &AsyncRouterProxy<'_>) -> anyhow::Result<()> {
        use Playback::*;
        match self {
            Self::Gain(Application(key), v) => proxy.set_app_volume(key, (*v).into()).await?,
            Self::Gain(Stream(key), v) => proxy.set_stream_volume(key, (*v).into()).await?,
            Self::Gain(Input(key), v) => proxy.set_input_volume(key, (*v).into()).await?,
            Self::MuteAllInputs => proxy.mute_all_inputs().await?,
            Self::UnmuteInputs(keys) => {
                // Keep this one ordered action. A disconnected mic must not block the rest.
                let mut result = Ok(());
                for key in keys {
                    if let Err(error) = proxy.set_input_mute(key, false).await {
                        result = Err(error);
                    }
                }
                result?;
            }
            Self::PauseOnUnplug(enabled) => proxy.set_pause_on_unplug(*enabled).await?,
            Self::Mute(Input(key), v) => proxy.set_input_mute(key, *v).await?,
            Self::Balance(Input(_), _) => anyhow::bail!("Input balance is unavailable"),
            Self::Gain(Output(key), v) => proxy.set_output_volume(key, (*v).into()).await?,
            Self::Mute(Application(key), v) => proxy.set_app_mute(key, *v).await?,
            Self::Mute(Stream(key), v) => proxy.set_stream_mute(key, *v).await?,
            Self::Mute(Output(key), v) => proxy.set_output_mute(key, *v).await?,
            Self::Balance(Application(key), v) => proxy.set_app_balance(key, (*v).into()).await?,
            Self::Balance(Stream(key), v) => proxy.set_stream_balance(key, (*v).into()).await?,
            Self::Balance(Output(key), v) => proxy.set_output_balance(key, (*v).into()).await?,
            Self::Route(key, output) => {
                proxy
                    .route_stream(key, output.as_deref().unwrap_or(""))
                    .await?
            }
            Self::Select { key, input: true } => proxy.select_input(key).await?,
            Self::Select { key, input: false } => proxy.select_output(key).await?,
        }
        Ok(())
    }
}
