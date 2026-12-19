//! Installing the waifu art into the app's data folder (S21/T13): copies the
//! four frames from the LangCore Live2D Studio model or from a folder the user
//! chooses, and records where they came from. All filesystem work lives here.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::live2d::{self, WaifuPaths};

/// Bumped whenever the installed frames change, so live views reload them.
static ART_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The current art generation.
pub fn art_generation() -> u64 {
    ART_GENERATION.load(Ordering::Acquire)
}

/// Why installing waifu art failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaifuInstallError {
    StudioNotFound(PathBuf),
    ArtNotFound(PathBuf),
    Io(String),
}

impl fmt::Display for WaifuInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StudioNotFound(path) => write!(f, "studio not found at {}", path.display()),
            Self::ArtNotFound(path) => write!(f, "no complete waifu art in {}", path.display()),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for WaifuInstallError {}

/// What Configuration › Appearance shows about the installed art.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaifuStatus {
    pub target: PathBuf,
    pub ready: bool,
    pub source: Option<PathBuf>,
    pub studio: PathBuf,
    pub studio_source: Option<PathBuf>,
}

/// The resolved paths for the current user.
pub fn default_paths() -> WaifuPaths {
    let home = dirs::home_dir().unwrap_or_default();
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    live2d::waifu_paths(&home, xdg.as_deref())
}

/// Whether `dir` has all four required frames.
pub fn has_required_art(dir: &Path) -> bool {
    live2d::required_art_present(dir, |path| path.is_file())
}

/// Current installed-art state for Settings.
pub fn status(paths: &WaifuPaths) -> WaifuStatus {
    let ready = has_required_art(&paths.target);
    let source = std::fs::read_to_string(&paths.state)
        .ok()
        .and_then(|text| live2d::parse_waifu_install(&text))
        .map(|state| PathBuf::from(state.source))
        .filter(|path| !path.as_os_str().is_empty());
    let studio_source = live2d::detect_art_source(&paths.studio, |path| path.is_file());
    WaifuStatus {
        target: paths.target.clone(),
        ready,
        source,
        studio: paths.studio.clone(),
        studio_source,
    }
}

/// Startup default: copy from the studio when the target lacks the art.
pub fn ensure_default_art(paths: &WaifuPaths) -> Result<Option<PathBuf>, String> {
    if has_required_art(&paths.target) {
        return Ok(None);
    }
    let Some(source) = live2d::detect_art_source(&paths.studio, |path| path.is_file()) else {
        return Ok(None);
    };
    copy_and_record(paths, &source).map_err(|error| error.to_string())?;
    Ok(Some(source))
}

/// Startup hook: install the default art best-effort and never fail the app.
pub fn ensure_default_art_best_effort() {
    let paths = default_paths();
    if let Err(error) = ensure_default_art(&paths) {
        eprintln!("nova: could not install the default waifu art: {error}");
    }
}

/// Re-copy the art from the studio model, even when the target already has it.
pub fn install_from_studio(paths: &WaifuPaths) -> Result<PathBuf, WaifuInstallError> {
    let Some(source) = live2d::detect_art_source(&paths.studio, |path| path.is_file()) else {
        return Err(WaifuInstallError::StudioNotFound(paths.studio.clone()));
    };
    copy_and_record(paths, &source)?;
    Ok(source)
}

/// Install the art from a folder the user chose.
pub fn install_from_folder(
    paths: &WaifuPaths,
    folder: &Path,
) -> Result<PathBuf, WaifuInstallError> {
    let Some(source) = live2d::detect_art_source(folder, |path| path.is_file()) else {
        return Err(WaifuInstallError::ArtNotFound(folder.to_path_buf()));
    };
    copy_and_record(paths, &source)?;
    Ok(source)
}

fn copy_and_record(paths: &WaifuPaths, source: &Path) -> Result<(), WaifuInstallError> {
    let plan = live2d::art_copy_plan(source, &paths.target);
    for entry in &plan {
        if let Some(parent) = entry.to.parent() {
            std::fs::create_dir_all(parent).map_err(|error| io_error(&entry.to, error))?;
        }
        std::fs::copy(&entry.from, &entry.to).map_err(|error| io_error(&entry.to, error))?;
    }
    let state = live2d::waifu_install_state(source);
    write_state_atomic(&paths.state, &state).map_err(|error| io_error(&paths.state, error))?;
    ART_GENERATION.fetch_add(1, Ordering::Release);
    Ok(())
}

fn io_error(path: &Path, error: std::io::Error) -> WaifuInstallError {
    WaifuInstallError::Io(format!("{}: {error}", path.display()))
}

/// Writes the state file through a temporary file and a rename, so a crash
/// leaves the previous record whole.
fn write_state_atomic(path: &Path, state: &live2d::WaifuInstallState) -> std::io::Result<()> {
    let text = live2d::encode_waifu_install(state).map_err(std::io::Error::other)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(live2d::WAIFU_STATE_FILE);
    let temp = dir.join(format!("{name}.{}-{nanos}.tmp", std::process::id()));
    let written = std::fs::write(&temp, text + "\n").and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gentle_core::live2d;

    use super::{
        WaifuInstallError, ensure_default_art, install_from_folder, install_from_studio, status,
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "nova-waifu-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_frames(dir: &std::path::Path, prefix: &str) {
        std::fs::create_dir_all(dir).unwrap();
        for file in live2d::WAIFU_FRAME_FILES {
            std::fs::write(dir.join(file), format!("{prefix}-{file}")).unwrap();
        }
    }

    fn assert_frames(dir: &std::path::Path, prefix: &str) {
        for file in live2d::WAIFU_FRAME_FILES {
            assert_eq!(
                std::fs::read(dir.join(file)).unwrap(),
                format!("{prefix}-{file}").into_bytes(),
                "{file}"
            );
        }
    }

    #[test]
    fn startup_copies_the_studio_model_frames_and_records_the_source() {
        let tmp = TempDir::new("startup");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));
        let studio_dir = live2d::studio_model_folder(&paths.studio);
        write_frames(&studio_dir, "studio");

        let copied = ensure_default_art(&paths).unwrap();
        assert_eq!(copied, Some(studio_dir.clone()));
        assert_frames(&paths.target, "studio");

        let state = live2d::parse_waifu_install(&std::fs::read_to_string(&paths.state).unwrap())
            .expect("state file parses");
        assert_eq!(state.source, studio_dir.to_string_lossy());
        assert_eq!(
            state.files,
            live2d::WAIFU_FRAME_FILES
                .iter()
                .map(|file| file.to_string())
                .collect::<Vec<_>>()
        );

        let data_dir = paths.state.parent().unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(data_dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "atomic write leaves no temp file");

        let status = status(&paths);
        assert!(status.ready);
        assert_eq!(status.source, Some(studio_dir));
        assert!(status.studio_source.is_some());
        assert_eq!(status.target, paths.target);
        assert_eq!(status.studio, paths.studio);
    }

    #[test]
    fn startup_keeps_existing_art_when_the_studio_is_missing() {
        let tmp = TempDir::new("keep");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));
        write_frames(&paths.target, "kept");

        assert_eq!(ensure_default_art(&paths).unwrap(), None);
        assert_frames(&paths.target, "kept");
        assert!(!paths.state.exists());
        let status = status(&paths);
        assert!(status.ready);
        assert_eq!(status.source, None);
    }

    #[test]
    fn startup_without_art_or_studio_keeps_the_placeholder() {
        let tmp = TempDir::new("placeholder");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));

        assert_eq!(ensure_default_art(&paths).unwrap(), None);
        assert!(!paths.target.exists());
        assert!(!paths.state.exists());
        assert!(!status(&paths).ready);
    }

    #[test]
    fn installing_from_a_chosen_folder_replaces_art_and_rejects_incomplete_folders() {
        let tmp = TempDir::new("chosen");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));
        write_frames(&paths.target, "old");

        let custom = tmp.path().join("custom");
        write_frames(&custom, "custom");
        assert_eq!(install_from_folder(&paths, &custom).unwrap(), custom);
        assert_frames(&paths.target, "custom");
        let state_text = std::fs::read_to_string(&paths.state).unwrap();
        assert_eq!(
            live2d::parse_waifu_install(&state_text).unwrap().source,
            custom.to_string_lossy()
        );

        let incomplete = tmp.path().join("incomplete");
        std::fs::create_dir_all(&incomplete).unwrap();
        for file in ["idle.png", "talk.png", "blink.png"] {
            std::fs::write(incomplete.join(file), "bad").unwrap();
        }
        let before_frames = std::fs::read(paths.target.join("idle.png")).unwrap();
        assert_eq!(
            install_from_folder(&paths, &incomplete),
            Err(WaifuInstallError::ArtNotFound(incomplete))
        );
        assert_eq!(
            std::fs::read(paths.target.join("idle.png")).unwrap(),
            before_frames,
            "a rejected folder leaves installed art unchanged"
        );
        assert_eq!(
            std::fs::read_to_string(&paths.state).unwrap(),
            state_text,
            "a rejected folder leaves the recorded source unchanged"
        );
    }

    #[test]
    fn reinstall_from_studio_overwrites_art_and_records_the_studio() {
        let tmp = TempDir::new("reinstall");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));
        write_frames(&paths.target, "old");
        let studio_dir = live2d::studio_model_folder(&paths.studio);
        write_frames(&studio_dir, "studio");

        assert_eq!(install_from_studio(&paths).unwrap(), studio_dir);
        assert_frames(&paths.target, "studio");
        let state =
            live2d::parse_waifu_install(&std::fs::read_to_string(&paths.state).unwrap()).unwrap();
        assert_eq!(state.source, studio_dir.to_string_lossy());
    }

    #[test]
    fn a_missing_studio_reports_an_error_without_touching_existing_art() {
        let tmp = TempDir::new("missing");
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let paths = live2d::waifu_paths(&home, Some(&data));
        write_frames(&paths.target, "slice");

        assert_eq!(
            install_from_studio(&paths),
            Err(WaifuInstallError::StudioNotFound(paths.studio.clone()))
        );
        assert_frames(&paths.target, "slice");
        assert!(!paths.state.exists());
    }
}
