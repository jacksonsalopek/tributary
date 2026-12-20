use super::{APP_ID, View, WindowRoot, compact::Compact};
use gio::prelude::*;
use gpui::{
    App, AppContext, Application, Bounds, Global, WindowBounds, WindowHandle, WindowOptions, px,
    size,
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Workspace {
    Routing,
    Mixer,
}

impl Workspace {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Routing => "Tributary Routing",
            Self::Mixer => "Tributary Mixer",
        }
    }
    fn action(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::Mixer => "mixer",
        }
    }
}

#[derive(Default)]
struct Windows {
    routing: Option<WindowHandle<WindowRoot>>,
    quick: Option<WindowHandle<Compact>>,
    mixer: Option<WindowHandle<WindowRoot>>,
}
impl Global for Windows {}

pub(super) fn open(workspace: Workspace, cx: &mut App) {
    let windows = cx.global::<Windows>();
    let handle = match workspace {
        Workspace::Routing => windows.routing,
        Workspace::Mixer => windows.mixer,
    };
    if let Some(handle) = handle
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let dimensions = match workspace {
        Workspace::Mixer => size(px(820.), px(690.)),
        Workspace::Routing => size(px(1180.), px(760.)),
    };
    let bounds = Bounds::centered(None, dimensions, cx);
    match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(360.), px(420.))),
            window_decorations: (cx.compositor_name() == "Wayland")
                .then_some(gpui::WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            window.set_app_id(APP_ID);
            window.set_window_title(workspace.title());
            let view = cx.new(|cx| View::new(workspace, window, cx));
            window.focus(&view.read(cx).focus);
            let meters = view.read(cx).pane.meters();
            cx.new(|_| WindowRoot {
                editor: view,
                meters,
            })
        },
    ) {
        Ok(handle) => {
            let windows = cx.global_mut::<Windows>();
            match workspace {
                Workspace::Routing => windows.routing = Some(handle),
                Workspace::Mixer => windows.mixer = Some(handle),
            }
            cx.activate(true);
        }
        Err(error) => eprintln!("Could not open {}: {error}", workspace.title()),
    }
}

pub(super) fn route_ports(endpoint: &tributary_sdk::Endpoint, cx: &mut App) {
    open(Workspace::Routing, cx);
    if let Some(handle) = cx.global::<Windows>().routing {
        let _ = handle.update(cx, |root, window, cx| {
            root.editor
                .update(cx, |view, cx| view.route_ports(endpoint, window, cx));
        });
    }
}

#[derive(Clone, Copy)]
enum Request {
    Editor(Workspace),
    Quick,
}

impl Request {
    fn action(self) -> &'static str {
        match self {
            Self::Editor(w) => w.action(),
            Self::Quick => "quick-mixer",
        }
    }

    fn open(self, cx: &mut App) {
        if let Self::Editor(w) = self {
            return open(w, cx);
        }
        if let Some(panel) = cx.global::<Windows>().quick
            && panel
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let bounds = Bounds::centered(None, size(px(460.), px(crate::compact::BASE_HEIGHT)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(360.), px(crate::compact::BASE_HEIGHT))),
            kind: gpui::WindowKind::PopUp,
            titlebar: None,
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| {
            window.set_app_id(APP_ID);
            window.set_window_title("Tributary Quick Mixer");
            let panel = cx.new(|cx| Compact::live(window, cx));
            window.focus(&panel.read(cx).focus);
            panel
        }) {
            Ok(panel) => {
                cx.global_mut::<Windows>().quick = Some(panel);
                cx.activate(true);
            }
            Err(error) => eprintln!("Could not open Quick Mixer: {error}"),
        }
    }
}

pub(super) fn run() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let first = match args.as_slice() {
        [] | ["--routing"] => Request::Editor(Workspace::Routing),
        ["--mixer"] => Request::Editor(Workspace::Mixer),
        ["--quick-mixer"] => Request::Quick,
        #[cfg(debug_assertions)]
        ["--gallery"] => return crate::gallery::run(),
        ["-h" | "--help"] => {
            println!("tributary [--quick-mixer | --mixer | --routing]");
            return;
        }
        _ => {
            eprintln!("Usage: tributary [--quick-mixer | --mixer | --routing]");
            std::process::exit(2);
        }
    };
    let registration = gio::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    let requests = Rc::new(RefCell::new(VecDeque::new()));
    for workspace in [
        Request::Editor(Workspace::Routing),
        Request::Editor(Workspace::Mixer),
        Request::Quick,
    ] {
        let action = gio::SimpleAction::new(workspace.action(), None);
        let requests = requests.clone();
        action.connect_activate(move |_, _| requests.borrow_mut().push_back(workspace));
        registration.add_action(&action);
    }
    registration.connect_activate({
        let requests = requests.clone();
        move |_| {
            requests
                .borrow_mut()
                .push_back(Request::Editor(Workspace::Routing))
        }
    });
    if registration.register(gio::Cancellable::NONE).is_ok() && registration.is_remote() {
        registration.activate_action(first.action(), None);
        if let Some(bus) = registration.dbus_connection() {
            let _ = bus.flush_sync(gio::Cancellable::NONE);
        }
        return;
    }
    Application::new()
        .with_assets(crate::controls::Icons)
        .run(move |cx| {
            crate::theme::start(cx);
            crate::app_icons::start(cx);
            crate::input::bind_keys(cx);
            cx.set_global(Windows::default());
            crate::service::start(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    let model = cx.global::<crate::service::Model>().clone();
                    cx.spawn(async move |cx| {
                        while model.pending() {
                            gpui::Timer::after(Duration::from_millis(10)).await;
                        }
                        let _ = cx.update(|cx| {
                            if cx.windows().is_empty() {
                                cx.quit();
                            }
                        });
                    })
                    .detach();
                }
            })
            .detach();
            first.open(cx);
            cx.spawn(async move |cx| {
                let _registration = registration;
                let glib = gio::glib::MainContext::default();
                loop {
                    while glib.pending() {
                        glib.iteration(false);
                    }
                    for workspace in requests.borrow_mut().drain(..) {
                        let _ = cx.update(|cx| workspace.open(cx));
                    }
                    gpui::Timer::after(Duration::from_millis(40)).await;
                }
            })
            .detach();
        });
}
