use gio::{glib, prelude::*};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

pub fn sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

pub fn background(startup: bool, done: impl FnOnce(Result<(), String>) + 'static) {
    let done = Rc::new(RefCell::new(Some(done)));
    let finish = move |result| {
        if let Some(done) = done.borrow_mut().take() {
            done(result);
        }
    };
    glib::MainContext::default().spawn_local(async move {
        let finish = Rc::new(finish);
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus,
            Err(error) => {
                finish(Err(error.to_string()));
                return;
            }
        };
        let Some(sender) = bus.unique_name() else {
            finish(Err("Missing session bus name".into()));
            return;
        };
        let sender = sender.trim_start_matches(':').replace('.', "_");
        let token = format!("tributary_{}", tributary_sdk::new_id());
        let request = format!("{PATH}/request/{sender}/{token}");
        let subscription = Rc::new(RefCell::new(None::<gio::SignalSubscription>));
        let signal = Rc::downgrade(&subscription);
        let response = finish.clone();
        let listener = bus.subscribe_to_signal(
            Some(DESKTOP),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(&request),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal_ref| {
                let values = signal_ref
                    .parameters
                    .get::<(u32, HashMap<String, glib::Variant>)>();
                let success = values.is_some_and(|(code, options)| {
                    code == 0
                        && options
                            .get("background")
                            .and_then(glib::Variant::get::<bool>)
                            == Some(true)
                        && options
                            .get("autostart")
                            .and_then(glib::Variant::get::<bool>)
                            == Some(startup)
                });
                if success {
                    response(Ok(()));
                } else {
                    response(Err("Background permission was not granted".into()));
                }
                if let Some(subscription) = signal.upgrade() {
                    subscription.borrow_mut().take();
                }
            },
        );
        subscription.replace(Some(listener));
        let options = HashMap::from([
            ("handle_token", token.to_variant()),
            (
                "reason",
                "Keep your virtual audio devices running when the window closes".to_variant(),
            ),
            ("autostart", startup.to_variant()),
            (
                "commandline",
                vec!["tributary-launch", "--daemon"].to_variant(),
            ),
        ]);
        let result = bus
            .call_future(
                Some(DESKTOP),
                PATH,
                "org.freedesktop.portal.Background",
                "RequestBackground",
                Some(&("", options).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                10_000,
            )
            .await;
        if let Err(error) = result {
            subscription.borrow_mut().take();
            finish(Err(error.to_string()));
            return;
        }
        glib::timeout_add_local_once(Duration::from_secs(90), move || {
            if subscription.borrow_mut().take().is_some() {
                finish(Err("The background portal did not respond".into()));
            }
        });
    });
}
