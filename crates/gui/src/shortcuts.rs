use super::{Dialog, View, button, column, heading, row, subdued};
use gpui::{ClipboardItem, Context, Div, Window, div, prelude::*};
use tributary_sdk::{Client, shortcuts::actions};

pub struct Setup {
    hyprland_example: Option<(&'static str, &'static str)>,
    launcher: String,
    feedback: Option<&'static str>,
    copied: Option<String>,
}

impl Setup {
    fn new() -> Self {
        let hyprland = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|desktop| desktop.eq_ignore_ascii_case("Hyprland"))
            || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
        let launcher = if super::portal::sandboxed() {
            "flatpak run --command=tributaryctl audio.fluid.Tributary".into()
        } else {
            std::env::current_exe()
                .ok()
                .map(|path| path.with_file_name("tributaryctl"))
                .filter(|path| path.is_file())
                .map(|path| gio::glib::shell_quote(path).to_string_lossy().into_owned())
                .unwrap_or_else(|| "tributaryctl".into())
        };
        let hyprland_example = hyprland.then(|| {
            if gio::glib::user_config_dir()
                .join("hypr/hyprland.lua")
                .is_file()
            {
                (
                    "hyprland.lua",
                    "hl.bind(\"SUPER + F9\", hl.dsp.exec_cmd([[COMMAND]]))",
                )
            } else {
                ("hyprland.conf", "bind = SUPER, F9, exec, COMMAND")
            }
        });
        Self {
            hyprland_example,
            launcher,
            feedback: None,
            copied: None,
        }
    }

    pub(super) fn render(&self, view: &View, cx: &Context<View>) -> Div {
        let Some(snapshot) = &view.snapshot else {
            return column().child(subdued("Waiting for the audio service…"));
        };
        if snapshot.config.devices.is_empty() {
            return column().child(subdued("Create a virtual device to assign a shortcut."));
        }
        let mut body = column().gap_3();
        if let Some((file, example)) = self.hyprland_example {
            body = body
                .child(subdued(format!(
                    "In {file}, replace COMMAND with a copied action and choose an unused key."
                )))
                .child(div().font_family("monospace").text_sm().child(example));
        } else {
            body = body.child(subdued("Open your desktop’s shortcut settings, or copy a command for a custom keyboard shortcut."));
            if view.shortcut_setup_pending {
                body = body.child(subdued("Waiting for desktop settings…"));
            } else {
                body = body.child(row().child(button(
                    "setup-shortcuts",
                    "Open desktop settings",
                    cx,
                    |view, _, cx| view.configure_desktop_shortcuts(cx),
                )));
            }
        }
        if let Some(feedback) = self.feedback {
            body = body.child(subdued(feedback));
        }
        let rows = actions(&snapshot.config)
            .enumerate()
            .map(|(index, (action, label))| {
                let id = action.id();
                let copied = self.copied.as_ref() == Some(&id);
                // Config validation restricts action IDs to ASCII letters, numbers and hyphens.
                let command = format!("{} {}", self.launcher, action.command_args().join(" "));
                row().py_1().child(heading(label).flex_1().min_w_0()).child(
                    button(
                        ("copy-command", index),
                        if copied { "Copied" } else { "Copy command" },
                        cx,
                        move |view, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            if let Some(Dialog::Shortcuts(setup)) = &mut view.dialog {
                                setup.copied = Some(id.clone());
                            }
                        },
                    )
                    .flex_shrink_0(),
                )
            });
        body.child(column().children(rows))
    }
}

impl View {
    pub(super) fn open_shortcuts(&mut self, window: &mut Window) {
        self.notice = None;
        self.dialog = Some(Dialog::Shortcuts(Setup::new()));
        window.focus(&self.dialog_focus);
    }

    fn configure_desktop_shortcuts(&mut self, cx: &mut Context<Self>) {
        if self.shortcut_setup_pending {
            return;
        }
        self.shortcut_setup_pending = true;
        let task = cx.background_spawn(async {
            Client::connect().and_then(|client| client.configure_shortcuts())
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.shortcut_setup_pending = false;
                if let Some(Dialog::Shortcuts(setup)) = &mut view.dialog {
                    setup.feedback = Some(match result {
                        Ok(()) => "Shortcut setup was sent to your desktop.",
                        Err(error) if error.to_string().contains("Shortcut setup canceled") => "Shortcut setup canceled.",
                        Err(error) => {
                            eprintln!("Global Shortcuts: {error:#}");
                            "Desktop shortcut setup is unavailable. Copy a command to assign it in your keyboard settings."
                        }
                    });
                }
                cx.notify();
            });
        }).detach();
    }
}
