//! User configuration and the files the daemon owns.

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::bluetooth::Address;
use crate::pose::Mount;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Only needed to pick one of several buds, or to try a model other than the Buds4 Pro.
    pub address: Option<Address>,
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = xdg("XDG_CONFIG_HOME", ".config")?.join("headbuds/config.toml");
        match read(&path)? {
            Some(text) => {
                toml::from_str(&text).with_context(|| format!("invalid config in {}", path.display()))
            }
            None => Ok(Self::default()),
        }
    }
}

/// The runtime directory is private to the user, which is what keeps other users out.
pub fn socket_path() -> Result<PathBuf> {
    let dir = env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(dir).join("headbuds.sock"))
}

pub fn calibration_path() -> Result<PathBuf> {
    Ok(xdg("XDG_STATE_HOME", ".local/state")?.join("headbuds/calibration.json"))
}

pub fn load_calibration(path: &Path) -> Result<Option<Mount>> {
    let Some(text) = read(path)? else { return Ok(None) };
    let mount =
        serde_json::from_str(&text).with_context(|| format!("invalid calibration in {}", path.display()))?;
    Ok(Some(mount))
}

pub fn save_calibration(path: &Path, mount: Mount) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension("tmp");
    fs::write(&partial, serde_json::to_string(&mount)?)?;
    fs::rename(&partial, path)?;
    Ok(())
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn xdg(variable: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(dir) = env::var_os(variable).map(PathBuf::from).filter(|d| d.is_absolute()) {
        return Ok(dir);
    }
    Ok(PathBuf::from(env::var_os("HOME").context("HOME is not set")?).join(fallback))
}
