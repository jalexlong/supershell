use crate::paths::test_mode_root;
use directories::UserDirs;
use std::path::{Component, Path, PathBuf};

/// `~/Construct`. Under `SUPERSHELL_TEST_MODE` it moves next to the test's save
/// data (`$XDG_DATA_HOME/Construct`), so tests never write to the real home
/// folder and tests running in parallel never share a world.
pub fn default_construct_root() -> Option<PathBuf> {
    if let Some(root) = test_mode_root() {
        return Some(root.join("Construct"));
    }
    UserDirs::new().map(|user_dirs| user_dirs.home_dir().join("Construct"))
}

/// Where a course's path conditions may look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathPolicy {
    /// Game mode: relative paths inside `~/Construct`.
    Construct,
    /// Guide mode: `~/…` or absolute paths at or under one of these roots.
    Roots(Vec<PathBuf>),
}

impl PathPolicy {
    /// Expands a guide course's `roots`. A root that isn't `~/…` or absolute,
    /// or that contains `..`, is dropped (`--validate` reports it).
    pub fn from_roots(roots: &[String]) -> Self {
        PathPolicy::Roots(roots.iter().filter_map(|r| expand_guide_path(r)).collect())
    }

    /// The real path for a condition's `path`, or `None` (fail closed).
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        match self {
            PathPolicy::Construct => {
                default_construct_root().and_then(|root| resolve_construct_path(&root, path))
            }
            PathPolicy::Roots(roots) => {
                let full = expand_guide_path(path)?;
                roots
                    .iter()
                    .any(|root| full.starts_with(root))
                    .then_some(full)
            }
        }
    }
}

/// `~` and `~/x` (from `$HOME`) or an absolute path, with no `..`. Anything
/// else is `None`: relative paths have no fixed meaning in a guide course.
pub fn expand_guide_path(path: &str) -> Option<PathBuf> {
    let path = path.trim();
    let full = if path == "~" {
        PathBuf::from(std::env::var_os("HOME")?)
    } else if let Some(rest) = path.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else if path.starts_with('/') {
        PathBuf::from(path)
    } else {
        return None;
    };
    if full
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return None;
    }
    Some(full)
}

pub fn resolve_construct_path(root: &Path, relative_path: &str) -> Option<PathBuf> {
    let path = Path::new(relative_path);

    if relative_path.trim().is_empty() || path.is_absolute() {
        return None;
    }

    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::Prefix(_) | Component::RootDir
        )
    }) {
        return None;
    }

    Some(root.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root() -> PathBuf {
        PathBuf::from("/tmp/supershell-test-construct")
    }

    #[test]
    fn resolve_construct_path_allows_normal_relative_paths() {
        assert_eq!(
            resolve_construct_path(&test_root(), "Memory_Bank/welcome.txt"),
            Some(PathBuf::from(
                "/tmp/supershell-test-construct/Memory_Bank/welcome.txt"
            ))
        );
    }

    #[test]
    fn resolve_construct_path_rejects_parent_directory_traversal() {
        assert_eq!(resolve_construct_path(&test_root(), "../outside.txt"), None);
        assert_eq!(
            resolve_construct_path(&test_root(), "Memory_Bank/../../outside.txt"),
            None
        );
    }

    #[test]
    fn resolve_construct_path_rejects_absolute_paths() {
        assert_eq!(
            resolve_construct_path(&test_root(), "/tmp/outside.txt"),
            None
        );
    }

    fn roots(list: &[&str]) -> PathPolicy {
        PathPolicy::Roots(list.iter().map(PathBuf::from).collect())
    }

    #[test]
    fn roots_allow_paths_at_or_under_a_root() {
        let policy = roots(&["/home/pi/unit3", "/etc/hosts"]);
        assert_eq!(
            policy.resolve("/home/pi/unit3/id-card.txt"),
            Some(PathBuf::from("/home/pi/unit3/id-card.txt"))
        );
        assert_eq!(
            policy.resolve("/etc/hosts"),
            Some(PathBuf::from("/etc/hosts"))
        );
    }

    #[test]
    fn roots_refuse_everything_else() {
        let policy = roots(&["/home/pi/unit3", "/etc/hosts"]);
        assert_eq!(policy.resolve("/etc/shadow"), None);
        assert_eq!(
            policy.resolve("/home/pi/unit30/x"),
            None,
            "not a sibling prefix"
        );
        assert_eq!(policy.resolve("/home/pi/unit3/../.ssh/id_ed25519"), None);
        assert_eq!(policy.resolve("unit3/id-card.txt"), None, "relative");
        assert_eq!(policy.resolve(""), None);
    }

    #[test]
    fn guide_paths_expand_home() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            expand_guide_path("~/unit3"),
            Some(PathBuf::from(&home).join("unit3"))
        );
        assert_eq!(expand_guide_path("~"), Some(PathBuf::from(&home)));
        assert_eq!(expand_guide_path("~pi/unit3"), None);
    }

    #[test]
    fn resolve_construct_path_rejects_empty_paths() {
        assert_eq!(resolve_construct_path(&test_root(), ""), None);
        assert_eq!(resolve_construct_path(&test_root(), "   "), None);
    }
}
