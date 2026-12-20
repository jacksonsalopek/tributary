use anyhow::{Context, Result, bail};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use tributary_sdk::model::Config;

pub(super) fn load(path: &Path) -> Result<(Config, Option<String>)> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Config::default(), None)),
        Err(e) => return Err(e).with_context(|| format!("Reading {}", path.display())),
    };
    #[derive(serde::Deserialize)]
    struct Schema {
        version: u64,
    }
    if let Ok(Schema { version }) = serde_json::from_slice::<Schema>(&bytes)
        && version != u64::from(Config::default().version)
    {
        bail!(
            "Unsupported configuration version {version} in {}",
            path.display()
        );
    }
    let config = (|| -> Result<Config> {
        let config: Config = serde_json::from_slice(&bytes)?;
        config.validate()?;
        Ok(config)
    })();
    match config {
        Ok(config) => Ok((config, None)),
        Err(error) => {
            let backup = preserve_invalid(path, &bytes)?;
            Ok((
                Config::default(),
                Some(format!(
                    "Loaded safe defaults. Invalid configuration ({error}) saved at {}",
                    backup.display()
                )),
            ))
        }
    }
}

// Leave the original in place until a successful user edit. Repeated launches
// reuse the same backup, including when two clients activate the service.
fn preserve_invalid(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let mut temporary = NamedTempFile::new_in(path.parent().context("Missing config directory")?)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    for index in 1.. {
        let backup = path.with_extension(format!("invalid-{index}.json"));
        match temporary.persist_noclobber(&backup) {
            Ok(_) => {
                sync_parent(&backup);
                return Ok(backup);
            }
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
                if fs::read(&backup)? == bytes {
                    return Ok(backup);
                }
                temporary = e.file;
            }
            Err(e) => return Err(e.error).context("Preserving invalid configuration"),
        }
    }
    unreachable!()
}

fn sync_parent(path: &Path) {
    // The rename has committed. Returning a failure here would keep the old
    // in-memory revision while readers already see the new file.
    if let Some(parent) = path.parent()
        && let Err(error) = File::open(parent).and_then(|dir| dir.sync_all())
    {
        eprintln!(
            "Could not sync {} after saving configuration: {error}",
            parent.display()
        );
    }
}

pub(super) fn save(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let parent = path
        .parent()
        .context("Configuration needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    {
        let mut buffer = std::io::BufWriter::new(&mut file);
        serde_json::to_writer_pretty(&mut buffer, value)?;
        buffer.write_all(b"\n")?;
        buffer.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    sync_parent(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_preserves_each_invalid_file_and_accepts_the_next_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        for (index, bytes) in [
            &b"{broken"[..],
            br#"{"version":1,"devices":[],"preferences":{"default_channels":3,"show_tray":false,"start_at_login":false}}"#,
        ].into_iter().enumerate() {
            fs::write(&path, bytes).unwrap();
            let (mut config, warning) = load(&path).unwrap();
            assert!(config.devices.is_empty());
            assert!(config.output_equalizers.is_empty());
            assert_eq!(load(&path).unwrap().1, warning);
            assert_eq!(fs::read(&path).unwrap(), bytes);
            let backup = path.with_extension(format!("invalid-{}.json", index + 1));
            assert!(warning.unwrap().contains(backup.to_str().unwrap()));
            config.preferences.default_channels = 4;
            save(&path, &config).unwrap();
            assert_eq!(fs::read(backup).unwrap(), bytes);
            let (restored, warning) = load(&path).unwrap();
            assert_eq!(restored.preferences.default_channels, 4);
            assert!(warning.is_none());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 3);
    }

    #[test]
    fn a_newer_schema_is_preserved_even_when_required_v1_fields_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let bytes = br#"{"version":2,"different_schema":true}"#;
        fs::write(&path, bytes).unwrap();
        assert!(load(&path).unwrap_err().to_string().contains("version 2"));
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
}
