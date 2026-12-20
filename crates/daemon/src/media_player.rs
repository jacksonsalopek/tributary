//! Mirror explicit mixer writes to Waterfox's active media element. Observed
//! PipeWire changes (including our own echo) never issue MPRIS writes.
use std::time::Duration;
use zbus::{Connection, fdo::DBusProxy, zvariant::Value};

pub(super) async fn sync_volume(connection: &Connection, pid: u32, gain: f64) {
    // The native stream has already been set. A suspended browser or missing
    // media session shouldn't hold up the fader or fail a successful write.
    let _ = futures_lite::future::or(set_volume(connection, pid, gain), async {
        async_io::Timer::after(Duration::from_millis(80)).await;
        None
    })
    .await;
}

async fn set_volume(connection: &Connection, pid: u32, gain: f64) -> Option<()> {
    let bus = DBusProxy::new(connection).await.ok()?;
    for name in bus.list_names().await.ok()? {
        if !is_browser_player(&name) {
            continue;
        }
        let Ok(owner) = bus.get_name_owner(name.into()).await else {
            continue;
        };
        if bus
            .get_connection_unix_process_id(owner.as_ref().into())
            .await
            .ok()
            != Some(pid)
        {
            continue;
        }
        // Use the verified unique owner, even if a different instance takes
        // the well-known name between lookup and the property write.
        connection
            .call_method(
                Some(owner.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &("org.mpris.MediaPlayer2.Player", "Volume", Value::F64(gain)),
            )
            .await
            .ok()?;
        return Some(());
    }
    None
}

fn is_browser_player(name: &str) -> bool {
    name.strip_prefix("org.mpris.MediaPlayer2.")
        .is_some_and(|player| matches!(player.split('.').next(), Some("firefox" | "waterfox")))
}

#[test]
fn recognizes_waterfox_media_names() {
    assert!(is_browser_player(
        "org.mpris.MediaPlayer2.firefox.instance_1_4349"
    ));
    assert!(is_browser_player("org.mpris.MediaPlayer2.waterfox"));
    assert!(!is_browser_player("org.mpris.MediaPlayer2.firefox-other"));
    assert!(!is_browser_player("org.mpris.MediaPlayer2.vlc"));
}
