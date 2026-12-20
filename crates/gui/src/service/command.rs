use tributary_sdk::AsyncRouterProxy;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Playback {
    Application(String),
    Stream(String),
    Output(String),
}

impl Playback {
    pub(crate) fn has_balance(&self, state: &super::State) -> bool {
        let Some(m) = &state.status.mixer else {
            return false;
        };
        match self {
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
    Balance(Playback, f32),
    Route(String, Option<String>),
    Select { key: String, input: bool },
}

impl Command {
    pub(super) async fn apply(&self, proxy: &AsyncRouterProxy<'_>) -> anyhow::Result<()> {
        use Playback::*;
        match self {
            Self::Gain(Application(key), v) => proxy.set_app_volume(key, (*v).into()).await?,
            Self::Gain(Stream(key), v) => proxy.set_stream_volume(key, (*v).into()).await?,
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
