//! Port-independent first-paint appearance cache for native webviews.
//!
//! Daemon pages use volatile loopback ports, so browser `localStorage` alone
//! cannot carry a theme through a daemon restart or tunnel re-home. The shell
//! keeps one bounded appearance snapshot per authoritative window host and
//! adds it to the next daemon URL before the document is parsed.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};

const MAX_CACHE_BYTES: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_THEME_ID_BYTES: usize = 96;
const MAX_COLOR_BYTES: usize = 192;
const LOCAL_KEY: &str = "local";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceBootstrap {
    mode: AppearanceMode,
    theme_id: String,
    background: String,
    accent: Option<String>,
}

impl AppearanceBootstrap {
    pub fn validate(&self) -> anyhow::Result<()> {
        validate_text("theme id", &self.theme_id, MAX_THEME_ID_BYTES)?;
        validate_text("background", &self.background, MAX_COLOR_BYTES)?;
        if let Some(accent) = &self.accent {
            validate_text("accent", accent, MAX_COLOR_BYTES)?;
        }
        Ok(())
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("appearance bootstrap is always serializable")
    }

    /// The page's background as an opaque colour for the native web view's
    /// first paint, before the document can paint it (Windows: WebView2's
    /// default background is white for the seconds a loaded machine takes).
    /// `#rgb`, `#rrggbb` and `rgb(r, g, b)` parse; any other CSS colour falls
    /// back to the stock dark background in dark mode, and to none in light.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn first_paint_rgb(&self) -> Option<(u8, u8, u8)> {
        parse_rgb(self.background.trim()).or(match self.mode {
            AppearanceMode::Dark => Some((0x17, 0x17, 0x1c)),
            AppearanceMode::Light => None,
        })
    }
}

fn parse_rgb(css: &str) -> Option<(u8, u8, u8)> {
    if let Some(hex) = css.strip_prefix('#') {
        let digit = |i: usize, n: usize| u8::from_str_radix(hex.get(i..i + n)?, 16).ok();
        return match hex.len() {
            3 => Some((digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17)),
            6 => Some((digit(0, 2)?, digit(2, 2)?, digit(4, 2)?)),
            _ => None,
        };
    }
    let inner = css.strip_prefix("rgb(")?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(|p| p.trim().parse::<u8>().ok());
    let rgb = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(rgb)
}

fn validate_text(name: &str, value: &str, max_bytes: usize) -> anyhow::Result<()> {
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        bail!("invalid {name}");
    }
    Ok(())
}

/// Small atomically persisted cache, keyed by the shell-owned host scope.
pub struct AppearanceCache {
    path: PathBuf,
    entries: BTreeMap<String, AppearanceBootstrap>,
}

impl AppearanceCache {
    pub fn load_default() -> Self {
        Self::load(chimaera_core::data_dir().join("appearance-bootstrap.json"))
    }

    fn load(path: PathBuf) -> Self {
        let entries = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() > MAX_CACHE_BYTES => {
                tracing::warn!(
                    path = %path.display(),
                    "appearance cache exceeds its size cap; ignoring it"
                );
                BTreeMap::new()
            }
            Ok(_) => std::fs::read_to_string(&path)
                .ok()
                .and_then(|contents| {
                    serde_json::from_str::<BTreeMap<String, AppearanceBootstrap>>(&contents).ok()
                })
                .filter(|entries| {
                    entries.len() <= MAX_ENTRIES
                        && entries
                            .values()
                            .all(|appearance| appearance.validate().is_ok())
                })
                .unwrap_or_else(|| {
                    tracing::warn!(
                        path = %path.display(),
                        "invalid appearance cache; ignoring it"
                    );
                    BTreeMap::new()
                }),
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "failed to read appearance cache; ignoring it"
                );
                BTreeMap::new()
            }
        };
        Self { path, entries }
    }

    pub fn get(&self, alias: Option<&str>) -> Option<AppearanceBootstrap> {
        self.entries.get(&cache_key(alias)).cloned()
    }

    pub fn set(
        &mut self,
        alias: Option<&str>,
        appearance: AppearanceBootstrap,
    ) -> anyhow::Result<()> {
        appearance.validate()?;
        let key = cache_key(alias);
        if self.entries.get(&key) == Some(&appearance) {
            return Ok(());
        }
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_ENTRIES {
            bail!("appearance cache is full");
        }

        let mut next = self.entries.clone();
        next.insert(key, appearance);
        self.save(&next)?;
        self.entries = next;
        Ok(())
    }

    fn save(&self, entries: &BTreeMap<String, AppearanceBootstrap>) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(entries)?)
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        if let Err(error) = replace_file(&tmp, &self.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error)
                .with_context(|| format!("failed to replace {}", self.path.display()));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // Rust's std::fs::rename cannot replace an existing destination on
    // Windows. MoveFileExW provides the same-volume atomic replacement the
    // cache needs after its first snapshot, with write-through durability.
    let moved = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn cache_key(alias: Option<&str>) -> String {
    alias.map_or_else(|| LOCAL_KEY.to_string(), |alias| format!("host:{alias}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark() -> AppearanceBootstrap {
        AppearanceBootstrap {
            mode: AppearanceMode::Dark,
            theme_id: "chimaera-dark".to_string(),
            background: "#17171c".to_string(),
            accent: Some("#ff00ff".to_string()),
        }
    }

    #[test]
    fn cache_round_trips_per_host_and_rejects_oversized_values() {
        let dir = std::env::temp_dir().join(format!(
            "chimaera-appearance-test-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        let path = dir.join("appearance.json");
        let mut cache = AppearanceCache::load(path.clone());

        cache.set(None, dark()).unwrap();
        let mut updated_local = dark();
        updated_local.background = "#f4f1eb".to_string();
        cache.set(None, updated_local.clone()).unwrap();
        let mut remote = dark();
        remote.background = "#000000".to_string();
        cache.set(Some("cluster"), remote.clone()).unwrap();

        let loaded = AppearanceCache::load(path);
        assert_eq!(loaded.get(None), Some(updated_local));
        assert_eq!(loaded.get(Some("cluster")), Some(remote));

        let mut invalid = dark();
        invalid.background = "x".repeat(MAX_COLOR_BYTES + 1);
        assert!(invalid.validate().is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn first_paint_colour_parses_what_the_page_reports() {
        let with = |mode: AppearanceMode, background: &str| AppearanceBootstrap {
            mode,
            background: background.to_string(),
            ..dark()
        };
        assert_eq!(
            with(AppearanceMode::Light, "#fbfbfc").first_paint_rgb(),
            Some((0xfb, 0xfb, 0xfc))
        );
        assert_eq!(
            with(AppearanceMode::Light, "#abc").first_paint_rgb(),
            Some((0xaa, 0xbb, 0xcc))
        );
        assert_eq!(
            with(AppearanceMode::Dark, " rgb(23, 23, 28) ").first_paint_rgb(),
            Some((23, 23, 28))
        );
        // Anything else: the stock dark background in dark mode, none in light.
        assert_eq!(
            with(AppearanceMode::Dark, "color-mix(in srgb, red, blue)").first_paint_rgb(),
            Some((0x17, 0x17, 0x1c))
        );
        assert_eq!(
            with(AppearanceMode::Light, "rgb(1, 2, 3, 4)").first_paint_rgb(),
            None
        );
        assert_eq!(with(AppearanceMode::Light, "#ggg").first_paint_rgb(), None);
        assert_eq!(with(AppearanceMode::Light, "#éé").first_paint_rgb(), None);
    }
}
