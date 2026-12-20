use tributary_sdk::AsyncRouterProxy;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Playback {
    Application(String),
    Stream(String),
    Output(String),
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
