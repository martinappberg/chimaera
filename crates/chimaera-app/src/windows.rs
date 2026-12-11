//! Persistent window registry: which windows are open, on which host and
//! workspace, and where they sit on screen — `~/.chimaera/windows.json`.
//!
//! This is what makes the window *set* survive an app restart (quit, crash,
//! self-update): on launch the shell reopens every recorded window instead
//! of collapsing to a lone home window. Each record carries a stable window
//! id that rides the window URL as `win=` — the SPA keys its daemon-side
//! view state (layout tree) on it, so a reopened window is the same window,
//! not a lookalike. Closing a window removes its record (macOS convention:
//! a deliberately closed window stays closed); quitting keeps them all.
//!
//! Geometry is stored in logical pixels, which give a window its size on any
//! monitor, but a logical position names no monitor where monitors differ in
//! scale; Windows also stores the physical position (`physical_x`), which
//! the restore prefers.

use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// Scope of a compute-node (Mode 2) window: a view onto a job tunnel whose
/// lifetime is the allocation's walltime. Launch-time restore SKIPS records
/// carrying this — walltime death is honest; the home-screen card is the
/// reconnect path.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComputeScope {
    pub job_id: String,
    pub node: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowRecord {
    /// Stable across app restarts; the SPA's view-state key (`win=` in the
    /// window URL hash).
    pub id: String,
    /// Host alias; `None` = the local daemon.
    pub alias: Option<String>,
    /// Workspace id; `None` = the home screen.
    pub ws: Option<String>,
    /// Present on a compute-node window (never reopened at launch). The
    /// `default` keeps existing windows.json registries parsing.
    #[serde(default)]
    pub compute: Option<ComputeScope>,
    /// A torn-off solo window (see WindowScope::detached). Persisted so a
    /// restart reopens it AS detached — without this the restored scope is a
    /// plain one until the SPA re-asserts, a window where "open this
    /// workspace" can raise the torn-off pane.
    #[serde(default)]
    pub detached: bool,
    /// Outer position + inner size, logical pixels.
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    /// Windows: the outer position in physical pixels, beside the logical
    /// one. A logical position names no monitor where monitors differ in
    /// scale (tao converts it at the first scale whose monitor contains the
    /// result), so x=1920 on a 150% secondary (logical 1280) reopened on a
    /// 100% primary. Older builds and macOS/Linux ignore it.
    #[serde(default)]
    pub physical_x: Option<i32>,
    #[serde(default)]
    pub physical_y: Option<i32>,
    /// The window was maximized; the frame fields stay its frame from
    /// before, so restoring it after a relaunch gives back that size. Only
    /// Windows records it (see `shell::track_geometry`).
    #[serde(default)]
    pub maximized: bool,
    /// Windows: the work-area origin (physical pixels) of the monitor a
    /// maximized window was on. Win+Shift+Arrow moves a maximized window to
    /// another monitor without changing its normal frame, which still names
    /// the old one.
    #[serde(default)]
    pub maximized_on: Option<(i32, i32)>,
    /// Windows: the window was in full screen (F11). Like `maximized`, the
    /// frame fields and `maximized` stay what it had before, which is what
    /// leaving full screen returns to.
    #[serde(default)]
    pub fullscreen: bool,
}

impl WindowRecord {
    pub fn new(alias: Option<String>, ws: Option<String>) -> Self {
        WindowRecord {
            // Matches the view-state key alphabet ([A-Za-z0-9_-]{1,64}).
            id: format!("w-{}", &chimaera_core::generate_token()[..16]),
            alias,
            ws,
            compute: None,
            detached: false,
            x: None,
            y: None,
            width: None,
            height: None,
            physical_x: None,
            physical_y: None,
            maximized: false,
            maximized_on: None,
            fullscreen: false,
        }
    }
}

/// The open-window set, backed by `windows.json` (save-on-change, atomic,
/// load-tolerant like every chimaera store).
pub struct WindowRegistry {
    path: PathBuf,
    items: Vec<WindowRecord>,
    /// Geometry updates only mark dirty; `save_if_dirty` (a slow tick +
    /// exit) persists them — a window drag must not write a file per event.
    dirty: bool,
}

impl WindowRegistry {
    pub fn load_default() -> Self {
        Self::load(chimaera_core::data_dir().join("windows.json"))
    }

    pub fn load(path: PathBuf) -> Self {
        let items = match std::fs::read_to_string(&path) {
            Ok(contents) => match serde_json::from_str(&contents) {
                Ok(items) => items,
                Err(err) => {
                    tracing::warn!(path = %path.display(), %err,
                        "corrupt windows.json; starting with an empty window set");
                    Vec::new()
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                tracing::warn!(path = %path.display(), %err,
                    "failed to read windows.json; starting with an empty window set");
                Vec::new()
            }
        };
        let (items, dropped) = dedupe_ids(items);
        if dropped > 0 {
            tracing::warn!(path = %path.display(), dropped,
                "windows.json repeated window ids; keeping the first of each");
        }
        WindowRegistry {
            path,
            items,
            // Rewrite the cleaned set at the next save.
            dirty: dropped > 0,
        }
    }

    pub fn list(&self) -> Vec<WindowRecord> {
        self.items.clone()
    }

    /// Add or replace the record with `record.id`, persisting immediately
    /// (open/scope changes are rare and must survive a crash).
    pub fn upsert(&mut self, record: WindowRecord) {
        match self.items.iter_mut().find(|r| r.id == record.id) {
            Some(existing) => *existing = record,
            None => self.items.push(record),
        }
        self.persist();
    }

    /// Update what a window shows (the SPA swaps workspaces client-side).
    pub fn set_scope(&mut self, id: &str, alias: Option<String>, ws: Option<String>) {
        if let Some(record) = self.items.iter_mut().find(|r| r.id == id) {
            if record.alias != alias || record.ws != ws {
                record.alias = alias;
                record.ws = ws;
                self.persist();
            }
        }
    }

    /// Update a window's detachedness (a torn-off pane re-attaching, or a
    /// solo window converting to a full workbench on a workspace switch).
    pub fn set_detached(&mut self, id: &str, detached: bool) {
        if let Some(record) = self.items.iter_mut().find(|r| r.id == id) {
            if record.detached != detached {
                record.detached = detached;
                self.persist();
            }
        }
    }

    /// Whether any record carries `id` — a cheap membership probe that,
    /// unlike `list()`, does not clone the whole registry.
    pub fn contains(&self, id: &str) -> bool {
        self.items.iter().any(|r| r.id == id)
    }

    /// Whether the record with `id` is a compute (job) window.
    pub fn is_compute(&self, id: &str) -> bool {
        self.items.iter().any(|r| r.id == id && r.compute.is_some())
    }

    /// Update where a window sits (logical pixels; `physical` is the outer
    /// position in physical pixels, Windows only) — a frame the window has
    /// when it is neither maximized, minimized nor full screen, so this
    /// clears `maximized` and `fullscreen`. Deferred persistence: call
    /// `save_if_dirty` on a slow cadence.
    pub fn set_geometry(
        &mut self,
        id: &str,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        physical: Option<(i32, i32)>,
    ) {
        if let Some(record) = self.items.iter_mut().find(|r| r.id == id) {
            record.x = Some(x);
            record.y = Some(y);
            record.width = Some(width);
            record.height = Some(height);
            record.physical_x = physical.map(|(x, _)| x);
            record.physical_y = physical.map(|(_, y)| y);
            record.maximized = false;
            record.maximized_on = None;
            record.fullscreen = false;
            self.dirty = true;
        }
    }

    /// Mark a window maximized on the monitor whose work area starts at
    /// `on`, keeping its last normal frame (what it returns to when
    /// restored); a maximized window is not full screen. Deferred
    /// persistence, as `set_geometry`.
    pub fn set_maximized(&mut self, id: &str, on: Option<(i32, i32)>) {
        if let Some(record) = self.items.iter_mut().find(|r| r.id == id) {
            if !record.maximized || record.maximized_on != on || record.fullscreen {
                record.maximized = true;
                record.maximized_on = on;
                record.fullscreen = false;
                self.dirty = true;
            }
        }
    }

    /// Mark a window full screen, keeping its frame and `maximized` (what
    /// leaving full screen returns to). Deferred persistence, as
    /// `set_geometry`.
    pub fn set_fullscreen(&mut self, id: &str) {
        if let Some(record) = self.items.iter_mut().find(|r| r.id == id) {
            if !record.fullscreen {
                record.fullscreen = true;
                self.dirty = true;
            }
        }
    }

    pub fn remove(&mut self, id: &str) {
        let before = self.items.len();
        self.items.retain(|r| r.id != id);
        if self.items.len() != before {
            self.persist();
        }
    }

    pub fn save_if_dirty(&mut self) {
        if self.dirty {
            self.persist();
        }
    }

    fn persist(&mut self) {
        self.dirty = false;
        if let Err(err) = self.save() {
            tracing::error!(%err, "failed to persist window registry");
        }
    }

    fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.items)?)
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("failed to rename into {}", self.path.display()))?;
        Ok(())
    }
}

/// A screen rectangle in physical pixels: a monitor's work area (the screen
/// minus the taskbar) or a window's outer frame. Windows only, like the fit
/// below: macOS and the Linux window managers keep windows on screen.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[cfg(any(windows, test))]
impl ScreenRect {
    fn overlap(&self, other: &ScreenRect) -> i64 {
        let w = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let h = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        if w <= 0 || h <= 0 {
            0
        } else {
            i64::from(w) * i64::from(h)
        }
    }

    fn contains(&self, other: &ScreenRect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.x + other.width <= self.x + self.width
            && other.y + other.height <= self.y + self.height
    }
}

/// Where a window's outer `frame` must go to lie wholly on one monitor's
/// work area, or `None` when it already does (or no monitor is known).
/// The target is the area the frame overlaps most, else the first area —
/// the caller lists the primary monitor's first, so a frame saved on a
/// monitor that is gone lands there. The frame shrinks to the area, never
/// grows, and keeps as much of its position as fits. A frame across two
/// monitors goes to the one it overlaps most.
#[cfg(any(windows, test))]
pub fn fit_to_work_area(frame: ScreenRect, areas: &[ScreenRect]) -> Option<ScreenRect> {
    if areas.iter().any(|area| area.contains(&frame)) {
        return None;
    }
    target_area(frame, areas).map(|area| clamp_into(frame, area))
}

/// The second half of a fit, after the window moved where
/// `fit_to_work_area(before, areas)` said: where it must go to lie wholly on
/// that same area, judged by `after`, its frame as it stands after the move,
/// or `None` when it already does.
///
/// `before` and the fit are in the pixels of the monitor the window was on.
/// A move onto a monitor of another scale makes Windows rescale the window
/// (WM_DPICHANGED), so `after` is in the new monitor's pixels and keeps the
/// window's logical size; sizing to the fit's numbers would shrink it on a
/// larger scale and grow it on a smaller one. So the size comes from `after`
/// alone and is only ever reduced, to fit the area it is on now.
#[cfg(any(windows, test))]
pub fn settle_after_move(
    before: ScreenRect,
    after: ScreenRect,
    areas: &[ScreenRect],
) -> Option<ScreenRect> {
    let area = target_area(before, areas)?;
    (!area.contains(&after)).then(|| clamp_into(after, area))
}

/// Whether any of `frame` lies on one of `areas`: by the fit's own rule a
/// frame touching an area is fitted onto it, so a saved position there is
/// worth restoring. One on no area would put the window off every screen.
#[cfg(any(windows, test))]
pub fn on_a_work_area(frame: ScreenRect, areas: &[ScreenRect]) -> bool {
    areas.iter().any(|area| area.overlap(&frame) > 0)
}

/// The area `fit_to_work_area` puts `frame` on: one that holds it whole,
/// else the one it overlaps most, else the first.
#[cfg(any(windows, test))]
fn target_area(frame: ScreenRect, areas: &[ScreenRect]) -> Option<&ScreenRect> {
    areas
        .iter()
        .find(|area| area.contains(&frame))
        .or_else(|| {
            areas
                .iter()
                .filter(|area| area.overlap(&frame) > 0)
                .max_by_key(|area| area.overlap(&frame))
        })
        .or_else(|| areas.first())
}

/// `frame` shrunk to `area` where it is larger, then moved the least that
/// puts it wholly on it.
#[cfg(any(windows, test))]
fn clamp_into(frame: ScreenRect, area: &ScreenRect) -> ScreenRect {
    let width = frame.width.min(area.width);
    let height = frame.height.min(area.height);
    ScreenRect {
        x: frame.x.clamp(area.x, area.x + area.width - width),
        y: frame.y.clamp(area.y, area.y + area.height - height),
        width,
        height,
    }
}

/// The work areas a restored window may land on, the primary monitor's
/// first. A window maximized on a monitor that is still there goes back to
/// that one alone: Win+Shift+Arrow moves a maximized window without
/// changing its normal frame, which may still name another monitor.
#[cfg(any(windows, test))]
pub fn restore_areas(areas: &[ScreenRect], maximized_on: Option<(i32, i32)>) -> Vec<ScreenRect> {
    match maximized_on.and_then(|(x, y)| areas.iter().find(|a| a.x == x && a.y == y)) {
        Some(area) => vec![*area],
        None => areas.to_vec(),
    }
}

/// One record per id, the first kept. Two windows restored on one id would
/// share view state, and closing either would delete the record of both.
fn dedupe_ids(items: Vec<WindowRecord>) -> (Vec<WindowRecord>, usize) {
    let total = items.len();
    let mut seen = std::collections::HashSet::new();
    let kept: Vec<WindowRecord> = items
        .into_iter()
        .filter(|record| seen.insert(record.id.clone()))
        .collect();
    let dropped = total - kept.len();
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_window_id_loads_once_and_the_file_is_rewritten() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-windows-dup-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("windows.json");
        let mut first = WindowRecord::new(None, Some("ws-1".into()));
        first.id = "w-same".into();
        let mut second = WindowRecord::new(Some("other".into()), Some("ws-2".into()));
        second.id = "w-same".into();
        let third = WindowRecord::new(None, None);
        std::fs::write(
            &path,
            serde_json::to_vec(&vec![first, second, third.clone()]).unwrap(),
        )
        .unwrap();

        let mut reg = WindowRegistry::load(path.clone());
        let rows = reg.list();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "w-same");
        assert_eq!(rows[0].ws.as_deref(), Some("ws-1"), "the first record wins");
        assert_eq!(rows[1].id, third.id);
        reg.save_if_dirty();
        assert_eq!(WindowRegistry::load(path).list().len(), 2);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn registry_round_trips_and_removes() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-windows-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("windows.json");

        let mut reg = WindowRegistry::load(path.clone());
        assert!(reg.list().is_empty());

        let mut record = WindowRecord::new(Some("cluster".into()), Some("ws-1".into()));
        let id = record.id.clone();
        reg.upsert(record.clone());
        reg.set_geometry(&id, 10.0, 20.0, 1280.0, 840.0, Some((15, 30)));
        reg.save_if_dirty();
        record.ws = Some("ws-2".into());
        reg.set_scope(&id, record.alias.clone(), record.ws.clone());

        let loaded = WindowRegistry::load(path.clone());
        let rows = loaded.list();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].alias.as_deref(), Some("cluster"));
        assert_eq!(rows[0].ws.as_deref(), Some("ws-2"));
        assert_eq!(rows[0].width, Some(1280.0));
        assert_eq!(
            (rows[0].physical_x, rows[0].physical_y),
            (Some(15), Some(30))
        );
        assert!(!rows[0].maximized);

        // Maximizing keeps the frame from before and notes the monitor; a
        // later normal frame clears both.
        let mut loaded = loaded;
        loaded.set_maximized(&id, Some((1920, 0)));
        loaded.save_if_dirty();
        let row = &WindowRegistry::load(path.clone()).list()[0];
        assert!(row.maximized);
        assert_eq!(row.maximized_on, Some((1920, 0)));
        assert_eq!((row.x, row.width), (Some(10.0), Some(1280.0)));
        assert_eq!(row.physical_x, Some(15));
        loaded.set_geometry(&id, 30.0, 40.0, 900.0, 700.0, None);
        loaded.save_if_dirty();
        let row = &WindowRegistry::load(path.clone()).list()[0];
        assert!(!row.maximized);
        assert_eq!(row.maximized_on, None);
        assert_eq!(row.width, Some(900.0));
        assert_eq!(row.physical_x, None);

        loaded.remove(&id);
        assert!(WindowRegistry::load(path).list().is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn full_screen_keeps_the_frame_and_maximized_from_before() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-windows-fullscreen-{}",
            std::process::id()
        ));
        let path = dir.join("windows.json");
        let mut reg = WindowRegistry::load(path.clone());
        let record = WindowRecord::new(None, None);
        let id = record.id.clone();
        reg.upsert(record);
        reg.set_geometry(&id, 10.0, 20.0, 1280.0, 840.0, Some((15, 30)));
        reg.set_maximized(&id, Some((0, 0)));
        reg.set_fullscreen(&id);
        let row = &reg.list()[0];
        assert!(row.fullscreen && row.maximized);
        assert_eq!((row.width, row.physical_x), (Some(1280.0), Some(15)));
        // Quit while full screen from maximized: the next launch places the
        // normal frame, maximizes on that monitor, then enters full screen,
        // so leaving it returns to maximized.
        reg.save_if_dirty();
        let rows = WindowRegistry::load(path).list();
        let row = &rows[0];
        assert!(row.fullscreen && row.maximized);
        assert_eq!(row.maximized_on, Some((0, 0)));
        assert_eq!((row.x, row.width), (Some(10.0), Some(1280.0)));
        // Leaving full screen for the maximized window it was.
        reg.set_maximized(&id, Some((0, 0)));
        assert!(!reg.list()[0].fullscreen);
        // Or for a normal frame.
        reg.set_fullscreen(&id);
        reg.set_geometry(&id, 30.0, 40.0, 900.0, 700.0, Some((45, 60)));
        let row = &reg.list()[0];
        assert!(!row.fullscreen && !row.maximized);
    }

    #[test]
    fn a_record_from_an_older_build_loads_without_the_new_fields() {
        let row: WindowRecord =
            serde_json::from_str(r#"{"id":"w-1","alias":null,"ws":null,"width":800.0}"#).unwrap();
        assert!(!row.maximized && !row.fullscreen);
        assert_eq!((row.physical_x, row.maximized_on), (None, None));
    }

    #[test]
    fn a_window_maximized_on_another_monitor_goes_back_there() {
        // Maximized, then moved to the right-hand monitor with
        // Win+Shift+Right: the normal frame still sits on the primary.
        let primary = rect(0, 0, 1920, 1040);
        let right = rect(1920, 0, 2560, 1400);
        let areas = restore_areas(&[primary, right], Some((1920, 0)));
        assert_eq!(areas, vec![right]);
        assert_eq!(
            fit_to_work_area(rect(200, 100, 1000, 700), &areas),
            Some(rect(1920, 100, 1000, 700))
        );
        // That monitor is gone: every area, and the frame stays put.
        let areas = restore_areas(&[primary], Some((1920, 0)));
        assert_eq!(areas, vec![primary]);
        assert_eq!(fit_to_work_area(rect(200, 100, 1000, 700), &areas), None);
        assert_eq!(restore_areas(&[primary, right], None), vec![primary, right]);
    }

    #[test]
    fn a_frame_lands_on_a_monitor_left_of_or_above_the_primary() {
        // Monitors at negative origins: one left of the primary, one above.
        let left = rect(-2560, 0, 2560, 1400);
        let above = rect(0, -1080, 1920, 1040);
        let areas = [rect(0, 0, 1920, 1040), left, above];
        assert_eq!(
            fit_to_work_area(rect(-900, 1200, 1000, 700), &areas),
            Some(rect(-1000, 700, 1000, 700))
        );
        assert_eq!(
            fit_to_work_area(rect(100, -1200, 1000, 700), &areas),
            Some(rect(100, -1080, 1000, 700))
        );
        // Taller than the monitor above: shrinks to it, top at its top.
        assert_eq!(
            fit_to_work_area(rect(100, -1100, 1000, 1100), &[above]),
            Some(rect(100, -1080, 1000, 1040))
        );
    }

    fn rect(x: i32, y: i32, width: i32, height: i32) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_frame_on_screen_stays_where_it_is() {
        let areas = [rect(0, 0, 1920, 1040)];
        assert_eq!(fit_to_work_area(rect(100, 50, 1296, 879), &areas), None);
        assert_eq!(fit_to_work_area(rect(0, 0, 1920, 1040), &areas), None);
        assert_eq!(fit_to_work_area(rect(0, 0, 100, 100), &[]), None);
    }

    #[test]
    fn a_first_window_taller_than_a_small_screen_shrinks_to_its_work_area() {
        // 1366x768 with a 40 px taskbar; the default 1280x840 window plus
        // its frame, at the system's default position.
        let areas = [rect(0, 0, 1366, 728)];
        assert_eq!(
            fit_to_work_area(rect(26, 26, 1296, 919), &areas),
            Some(rect(26, 0, 1296, 728))
        );
    }

    #[test]
    fn a_frame_hanging_off_an_edge_moves_back_on() {
        let areas = [rect(0, 0, 1920, 1040)];
        assert_eq!(
            fit_to_work_area(rect(1500, 600, 800, 600), &areas),
            Some(rect(1120, 440, 800, 600))
        );
        assert_eq!(
            fit_to_work_area(rect(-8, -8, 1936, 1056), &areas),
            Some(rect(0, 0, 1920, 1040))
        );
    }

    #[test]
    fn a_frame_from_a_monitor_that_is_gone_lands_on_the_first_area() {
        // Primary first; the frame sat on a third monitor right of both.
        let areas = [rect(0, 0, 1920, 1040), rect(-1280, 0, 1280, 984)];
        assert_eq!(
            fit_to_work_area(rect(4000, 200, 1000, 700), &areas),
            Some(rect(920, 200, 1000, 700))
        );
    }

    #[test]
    fn a_frame_across_two_monitors_goes_to_the_one_it_overlaps_most() {
        let areas = [rect(0, 0, 1920, 1040), rect(1920, 0, 2560, 1400)];
        assert_eq!(
            fit_to_work_area(rect(1800, 100, 1000, 800), &areas),
            Some(rect(1920, 100, 1000, 800))
        );
    }

    #[test]
    fn a_window_moved_onto_a_larger_scale_keeps_the_size_windows_gave_it() {
        // Normal frame 1000x700 on a 100% primary, maximized on a 150%
        // right-hand 4K monitor: the fit moves it there in the primary's
        // pixels, and Windows rescales it to 1500x1050 on arrival.
        let right = rect(1920, 0, 3840, 2100);
        let areas = restore_areas(&[rect(0, 0, 1920, 1040), right], Some((1920, 0)));
        let before = rect(200, 100, 1000, 700);
        let fit = fit_to_work_area(before, &areas).unwrap();
        assert_eq!(fit, rect(1920, 100, 1000, 700));
        let after = rect(1920, 100, 1500, 1050);
        assert_eq!(
            settle_after_move(before, after, &areas),
            None,
            "not back to 1000 px"
        );
        // Rescaled past that monitor's edge: moved back on, and shrunk
        // only as far as that monitor's own work area.
        let small_right = rect(1920, 0, 1920, 1040);
        let before = rect(200, 100, 1500, 900);
        let after = rect(1920, 100, 2250, 1350);
        assert_eq!(
            settle_after_move(before, after, &[small_right]),
            Some(small_right)
        );
    }

    #[test]
    fn a_window_moved_onto_a_smaller_scale_never_grows_back() {
        // Saved 1500x1050 on a 150% monitor that is gone; it lands on the
        // 100% primary and Windows rescales it to 1000x700.
        let primary = rect(0, 0, 1920, 1040);
        let areas = [primary, rect(-3840, 0, 3840, 2100)];
        let before = rect(6000, 200, 1500, 1050);
        let fit = fit_to_work_area(before, &areas).unwrap();
        assert_eq!(fit, rect(420, 0, 1500, 1040));
        let after = rect(420, 0, 1000, 693);
        assert_eq!(
            settle_after_move(before, after, &areas),
            None,
            "stays 1000 px"
        );
        // Same scale: the move alone fitted it.
        assert_eq!(settle_after_move(before, fit, &areas), None);
    }

    #[test]
    fn a_saved_position_counts_only_on_a_present_work_area() {
        let areas = [rect(0, 0, 1920, 1040), rect(-2560, 0, 2560, 1400)];
        assert!(on_a_work_area(rect(100, 100, 1000, 700), &areas));
        assert!(on_a_work_area(rect(-2000, 900, 1000, 700), &areas));
        assert!(
            on_a_work_area(rect(1900, 1000, 1000, 700), &areas),
            "a corner on"
        );
        assert!(!on_a_work_area(rect(-30000, 100, 1000, 700), &areas));
        assert!(
            !on_a_work_area(rect(1920, 0, 1000, 700), &areas),
            "edge to edge"
        );
        assert!(!on_a_work_area(rect(100, 100, 1000, 700), &[]));
    }

    #[test]
    fn a_frame_from_a_larger_monitor_shrinks_to_the_smaller_one() {
        let areas = [rect(0, 0, 1280, 760)];
        assert_eq!(
            fit_to_work_area(rect(200, 100, 2400, 1300), &areas),
            Some(rect(0, 0, 1280, 760))
        );
    }
}
