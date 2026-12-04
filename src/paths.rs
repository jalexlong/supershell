use directories::ProjectDirs;
use std::path::PathBuf;

pub struct AppContext {
    pub library_path: PathBuf,
    pub save_path: PathBuf,
    /// Guide mode: `<course id>.json` progress files and `last`.
    pub guide_dir: PathBuf,
}

/// Under `SUPERSHELL_TEST_MODE`, the folder that holds everything a run writes:
/// `$XDG_DATA_HOME` (a per-test `TempDir`), or a fixed temp folder if unset.
/// Save data goes in `<root>/supershell`, the Construct in `<root>/Construct`.
/// `None` outside test mode.
pub fn test_mode_root() -> Option<PathBuf> {
    std::env::var("SUPERSHELL_TEST_MODE").ok()?;
    Some(
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("supershell-test")),
    )
}

pub fn build_app_context() -> AppContext {
    let data_dir = if let Some(root) = test_mode_root() {
        root.join("supershell")
    } else {
        let proj_dirs = ProjectDirs::from("com", "jalexlong", "supershell")
            .expect("Could not determine home directory");

        proj_dirs.data_dir().to_path_buf()
    };

    AppContext {
        library_path: data_dir.join("library"),
        save_path: data_dir.join("save.json"),
        guide_dir: data_dir.join("guide"),
    }
}
