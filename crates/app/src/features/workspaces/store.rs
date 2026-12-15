//! Reading and writing `workspaces.json` under the user's data dir.

use std::path::{Path, PathBuf};

use gentle_core::gentle_state::{FolderPermissionModes, PermissionMode};
use serde_json::Value;

use super::{SavedPane, SavedState};

/// Top-level key in `workspaces.json` holding the per-folder permission
/// defaults (S1). Gentle Shell's `permission-mode.json` is never touched.
const FOLDER_PERMISSION_MODES: &str = "folder_permission_modes";

fn file_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("workspaces.json"))
}

fn read_value(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn folder_modes_in(value: &Value) -> FolderPermissionModes {
    let Some(modes) = value
        .get(FOLDER_PERMISSION_MODES)
        .and_then(Value::as_object)
    else {
        return FolderPermissionModes::default();
    };
    FolderPermissionModes::from_entries(
        modes
            .iter()
            .filter_map(|(folder, mode)| Some((folder.clone(), mode.as_str()?.to_string()))),
    )
}

/// The saved list; empty when there is none or it can't be read. Folders a
/// build before #199 saved inside gentle-ai's managed install come back at
/// the profile, where a launch inside the install opens now
/// ([`super::heal_installed_roots`], `cli::default_cwd`).
pub fn load() -> SavedState {
    let mut state = file_path()
        .and_then(|path| load_from(&path))
        .unwrap_or_default();
    if let (Some(install), Some(home)) = (pi_rpc::managed_install_root(), dirs::home_dir()) {
        super::heal_installed_roots(&mut state, &install, &home, cfg!(windows));
    }
    state
}

/// The saved list. Panes this build can't restore (a kind from a newer
/// build, say) are dropped, keeping every workspace and tab around them. A
/// file that still doesn't read is copied aside before the list starts
/// empty, since the next save replaces it.
pub(super) fn load_from(path: &Path) -> Option<SavedState> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(state) = serde_json::from_str(&text) {
        return Some(state);
    }
    let lenient = serde_json::from_str::<Value>(&text)
        .ok()
        .map(drop_unknown_panes)
        .and_then(|value| serde_json::from_value(value).ok());
    if lenient.is_none() {
        let _ = std::fs::copy(path, path.with_extension("json.unreadable"));
    }
    lenient
}

/// `state` without the panes that don't read as a [`SavedPane`]: a split
/// keeps its other side, a tab left without panes goes, and the focused
/// pane and active tab fall back to the first.
fn drop_unknown_panes(mut state: Value) -> Value {
    let Some(workspaces) = state.get_mut("workspaces").and_then(Value::as_array_mut) else {
        return state;
    };
    for workspace in workspaces {
        let Some(tabs) = workspace.get_mut("tabs").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = tabs.len();
        tabs.retain_mut(
            |tab| match tab.get_mut("layout").map(Value::take).and_then(prune) {
                Some((layout, changed)) => {
                    tab["layout"] = layout;
                    if changed {
                        tab["focused"] = 0.into();
                    }
                    true
                }
                None => false,
            },
        );
        if tabs.len() != before {
            workspace["active_tab"] = 0.into();
        }
    }
    state
}

/// A layout without its unreadable leaves, and whether any went; `None`
/// when none is left.
fn prune(node: Value) -> Option<(Value, bool)> {
    if let Some(leaf) = node.get("leaf") {
        return serde_json::from_value::<SavedPane>(leaf.clone())
            .is_ok()
            .then_some((node, false));
    }
    let split = node.get("split")?;
    let first = split.get("first").cloned().and_then(prune);
    let second = split.get("second").cloned().and_then(prune);
    match (first, second) {
        (Some((first, a)), Some((second, b))) => {
            let mut node = node;
            node["split"]["first"] = first;
            node["split"]["second"] = second;
            Some((node, a || b))
        }
        (Some((only, _)), None) | (None, Some((only, _))) => Some((only, true)),
        (None, None) => None,
    }
}

pub fn save(state: &SavedState) -> std::io::Result<()> {
    match file_path() {
        Some(path) => save_to(&path, state),
        None => Ok(()),
    }
}

/// Written to a sibling and renamed over, so a crash mid-write keeps the old list.
pub(super) fn save_to(path: &Path, state: &SavedState) -> std::io::Result<()> {
    let mut value = serde_json::to_value(state).map_err(std::io::Error::other)?;
    // Folder permission defaults share this Nova-owned file; keep them when
    // the workspace list is saved.
    if let Some(existing) = read_value(path)
        && let Some(modes) = existing.get(FOLDER_PERMISSION_MODES)
    {
        value[FOLDER_PERMISSION_MODES] = modes.clone();
    }
    write_json_atomic(path, &value)
}

fn write_json_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

/// The folder permission defaults stored at `path`; `None` when the file is
/// absent or unreadable.
pub(super) fn load_folder_defaults_from(path: &Path) -> Option<FolderPermissionModes> {
    read_value(path).map(|value| folder_modes_in(&value))
}

/// Save `mode` as `folder`'s default in the Nova-owned `workspaces.json` at
/// `path`, preserving the workspace list and other folders. Rejects a blank
/// folder and an unreadable existing file instead of overwriting it.
pub(super) fn save_folder_default_to(
    path: &Path,
    folder: &str,
    mode: PermissionMode,
) -> std::io::Result<()> {
    let mut value = match read_value(path) {
        Some(value) if value.is_object() => value,
        Some(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "workspaces.json is not a JSON object",
            ));
        }
        None if path.exists() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "workspaces.json is unreadable",
            ));
        }
        None => Value::Object(serde_json::Map::new()),
    };
    let mut stored = folder_modes_in(&value);
    stored.set(folder, mode).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{error:?}"))
    })?;
    let modes: serde_json::Map<String, Value> = stored
        .entries()
        .map(|(folder, mode)| (folder, Value::String(mode)))
        .collect();
    value[FOLDER_PERMISSION_MODES] = Value::Object(modes);
    write_json_atomic(path, &value)
}

/// The default permission mode saved for `folder` in Nova's own storage.
pub fn folder_permission_default(folder: &str) -> Option<PermissionMode> {
    file_path()
        .and_then(|path| load_folder_defaults_from(&path))
        .and_then(|defaults| defaults.get(folder))
}

/// Save `mode` as `folder`'s default in Nova's own `workspaces.json`.
pub fn save_folder_permission_default(folder: &str, mode: PermissionMode) -> std::io::Result<()> {
    let path = file_path().ok_or_else(|| std::io::Error::other("no app data folder"))?;
    save_folder_default_to(&path, folder, mode)
}
