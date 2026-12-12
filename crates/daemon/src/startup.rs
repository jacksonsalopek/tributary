use anyhow::{Context, Result};
use std::{fs, path::Path};

pub fn configure(root: &Path, enabled: bool) -> Result<()> {
    if Path::new("/.flatpak-info").exists() {
        // The GTK client requests Flatpak autostart through the host portal.
        return Ok(());
    }
    let directory = root.join("autostart");
    let destination = directory.join("audio.fluid.Tributary.Daemon.desktop");
    if !enabled {
        return match fs::remove_file(destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        };
    }
    let binary = std::env::current_exe()?;
    let binary = binary
        .to_str()
        .context("The executable path is not UTF-8")?;
    anyhow::ensure!(
        !binary.contains(['\r', '\n']),
        "The executable path has a line break"
    );
    let binary = binary
        .replace('\\', "\\\\\\\\")
        .replace('"', "\\\\\"")
        .replace('`', "\\\\`")
        .replace('$', "\\\\$")
        .replace('%', "%%");
    fs::create_dir_all(&directory)?;
    let temporary = directory.join(".audio.fluid.Tributary.Daemon.desktop.tmp");
    fs::write(
        &temporary,
        format!(
            "[Desktop Entry]\nType=Application\nName=Tributary Audio Service\nExec=\"{binary}\"\nNoDisplay=true\n"
        ),
    )?;
    fs::rename(temporary, destination)?;
    Ok(())
}
