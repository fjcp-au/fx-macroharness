//! Finding the microspaces under the macrospace root, walking it as
//! the suite's design repo's macrospace design says, so the list agrees with
//! FXMacroscope's sidebar and fx-macromail's microboxes:
//!
//! - **From the root,** in name order (code-point order), never following
//!   symlinks (the no-follow walk, `walked`), so the walk stays inside the
//!   root and can't loop
//! - **Excluded:** every directory whose name matches one of the macrospace
//!   config's `exclude` patterns (fnmatch, case-sensitive; the layered
//!   files, `config`); `DEFAULT_EXCLUDE` when no file sets `exclude`, or
//!   one of them won't read
//! - **A microspace** is a directory holding a `.microspace/` directory; the
//!   walk doesn't go inside one, so a microspace holds no other
//! - **The root** is never one (its `.macrospace/` makes it a macrospace)
//!
//! An anonymous harness has no root and no walk: its microspaces are the
//! folders macroscope lists (`folder`), each one's location its canonical
//! absolute path, a folder with no `.microspace/` listed as plain.

use std::ffi::{CString, OsStr};
use std::path::{Path, PathBuf};

use crate::config;
use macroharness_wire::walked::{self, Dir, Kind};
use macroharness_wire::wire::MicrospaceInfo;

/// what a macrospace with no `exclude` walks with: the design's own example
pub const DEFAULT_EXCLUDE: &[&str] = &[".*", "__*", "node_modules", "target"];

/// the `exclude` patterns of the macrospace at `root`, with the user's
/// config at `user_config` beneath its own
pub fn exclude(root: &Path, user_config: &Path) -> Vec<String> {
    config::load_for(user_config, Some(root))
        .ok()
        .and_then(|config| config.exclude)
        .unwrap_or_else(|| DEFAULT_EXCLUDE.iter().map(|&p| p.to_owned()).collect())
}

/// every microspace under `root`, by location, in walk order
pub fn find(root: &Path, user_config: &Path) -> Vec<MicrospaceInfo> {
    find_under(root, "", &patterns(root, user_config))
}

/// the `exclude` patterns of the macrospace at `root`, as the walk matches them
pub fn patterns(root: &Path, user_config: &Path) -> Vec<CString> {
    exclude(root, user_config)
        .into_iter()
        .filter_map(|pattern| CString::new(pattern).ok())
        .collect()
}

/// every microspace the walk finds under `dir` (not `dir` itself), whose
/// location is `location` (`""`: the root); a link on the path to `dir` is
/// refused, as one below it is (`walked::root` would follow it)
pub fn find_under(dir: &Path, location: &str, exclude: &[CString]) -> Vec<MicrospaceInfo> {
    let Ok(dir) = walked::dir(dir) else {
        return Vec::new();
    };
    find_in(&dir, location, exclude)
}

/// every microspace the walk finds below the open folder `dir` (not `dir` itself), whose location is `location`:
/// each folder is opened once, from its parent's handle (one `openat`, one `getdirentries`, one `fstatat`), never
/// again from `/`
pub fn find_in(dir: &Dir, location: &str, exclude: &[CString]) -> Vec<MicrospaceInfo> {
    let mut found = Vec::new();
    walk(dir, location, exclude, &mut found);
    found
}

/// the recursion holds one handle a level, closed on return
fn walk(dir: &Dir, location: &str, exclude: &[CString], found: &mut Vec<MicrospaceInfo>) {
    let Ok(entries) = dir.entries() else {
        return;
    };
    let mut children: Vec<String> = entries
        .into_iter()
        // the entry's own type: a symlink is a symlink, not what it points at
        .filter(|(_, kind)| *kind == Kind::Dir)
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| !excluded(name, exclude))
        .collect();
    // code-point order, as FXMacroscope and fx-macromail walk
    children.sort();
    for name in children {
        // gone, refused or unreadable: skipped, as an unreadable folder always was
        let Ok(inner) = dir.open_dir(OsStr::new(&name)) else {
            continue;
        };
        let child = if location.is_empty() {
            name.clone()
        } else {
            format!("{location}/{name}")
        };
        if inner
            .kind(OsStr::new(".microspace"))
            .is_ok_and(|kind| kind == Kind::Dir)
        {
            found.push(MicrospaceInfo {
                location: child,
                name,
                ..MicrospaceInfo::default()
            });
        } else {
            walk(&inner, &child, exclude, found);
        }
    }
}

/// whether a directory called `name` is skipped: it matches a pattern
/// (`fnmatch`, no flags, as FXMacroscope matches)
pub fn excluded(name: &str, exclude: &[CString]) -> bool {
    let Ok(name) = CString::new(name) else {
        return true;
    };
    exclude
        .iter()
        // SAFETY: both are NUL-terminated strings that outlive the call
        .any(|pattern| unsafe { libc::fnmatch(pattern.as_ptr(), name.as_ptr(), 0) } == 0)
}

/// a directory, and not by way of a symlink (in it, or on the way to it)
pub fn is_real_dir(path: &Path) -> bool {
    walked::is_dir(path)
}

/// a folder to list, as its location: absolute, an existing directory,
/// symlinks resolved (so one folder always has one location), and not the
/// home directory or one holding it, which MICA refuses to open
/// anonymously (its sandbox could read everything under the folder)
pub fn canonical_folder(path: &str) -> Result<String, String> {
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err(format!("folder {path:?} is not an absolute path"));
    }
    // a start folder: a link on the way to it is resolved once; then it
    // must be a real folder, walked (after the home check, which opens
    // nothing)
    let real: PathBuf = given
        .canonicalize()
        .map_err(|err| format!("folder {path:?}: {err}"))?;
    let home = microprotocol_util::locations::home_dir();
    let home = home.canonicalize().unwrap_or(home);
    if holds(&real, &home) {
        return Err(format!(
            "refusing to list {} --- it holds the home directory ({}), and an anonymous \
             session's sandbox may read everything under its folder; list a folder inside it instead",
            real.display(),
            home.display()
        ));
    }
    if !walked::is_dir(&real) {
        return Err(format!("folder {path:?} is not a directory"));
    }
    real.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("folder {path:?} is not a UTF-8 path"))
}

/// `folder` is `inner` or holds it
fn holds(folder: &Path, inner: &Path) -> bool {
    inner.starts_with(folder)
}

/// a listed folder, as `microspaces` lists it: plain when it has no
/// `.microspace/` (or no longer exists)
pub fn folder(location: &str) -> MicrospaceInfo {
    let dir = Path::new(location);
    MicrospaceInfo {
        location: location.into(),
        name: dir
            .file_name()
            .map_or_else(|| "/".into(), |name| name.to_string_lossy().into_owned()),
        plain: !is_real_dir(&dir.join(".microspace")),
        ..MicrospaceInfo::default()
    }
}

/// a file-name-safe key for a macrospace root: its last component, and a
/// hash of the whole path (FNV-1a: stable for ever, which `DefaultHasher`
/// is not); the headless state file and the declared processes' logs are
/// named by it
pub fn root_key(root: &Path) -> String {
    let name: String = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in root.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{name}-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn microspace(root: &Path, at: &str) {
        fs::create_dir_all(root.join(at).join(".microspace")).unwrap();
    }

    /// no user-level config: the macrospace's alone
    const NO_USER: &str = "/nonexistent/fx-agents";

    fn found(root: &Path) -> Vec<(String, String)> {
        find(root, Path::new(NO_USER))
            .into_iter()
            .map(|item| (item.location, item.name))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|&(location, name)| (location.to_owned(), name.to_owned()))
            .collect()
    }

    #[test]
    fn walks_as_the_macrospace_design_says() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("macro");
        // the root is never one, and no depth stops the walk
        microspace(&root, "");
        microspace(&root, "a");
        microspace(&root, "b/c/d/e/f/g");
        microspace(&root, "tmp");
        // never inside a microspace
        microspace(&root, "a/inner");
        // excluded by default: hidden, `__*`, node_modules, target
        microspace(&root, ".hidden/x");
        microspace(&root, "__pycache__/x");
        microspace(&root, "target/x");
        microspace(&root, "x/node_modules/y");
        // name order, in walk order: `a` and what's under it before `a-b`
        microspace(&root, "m/z");
        microspace(&root, "m-n");
        // not microspaces: a file named .microspace, a symlinked one
        fs::create_dir_all(root.join("file")).unwrap();
        fs::write(root.join("file/.microspace"), "").unwrap();
        fs::create_dir_all(root.join("linked")).unwrap();
        std::os::unix::fs::symlink(root.join("a/.microspace"), root.join("linked/.microspace"))
            .unwrap();
        // a symlinked directory isn't followed
        std::os::unix::fs::symlink(root.join("a"), root.join("alias")).unwrap();

        assert_eq!(
            found(&root),
            pairs(&[
                ("a", "a"),
                ("b/c/d/e/f/g", "g"),
                ("m/z", "z"),
                ("m-n", "m-n"),
                ("tmp", "tmp"),
            ])
        );
    }

    #[test]
    fn the_macrospace_config_says_what_is_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        microspace(root, "keep");
        microspace(root, "build-1/x");
        microspace(root, ".dot/y");
        let header = "format = \"fx-macrospace-config\"\nversion = 2\n";
        let config = root.join(".macrospace");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.toml"),
            format!("{header}exclude = [\"build-*\"]\n"),
        )
        .unwrap();
        let no_user = Path::new(NO_USER);
        assert_eq!(exclude(root, no_user), ["build-*"]);
        assert_eq!(
            found(root),
            pairs(&[(".dot/y", "y"), ("keep", "keep")]),
            "its own patterns, not the defaults"
        );

        // the user's `exclude` beneath the macrospace's: it applies only
        // where the macrospace sets none
        let user = tempfile::tempdir().unwrap();
        fs::write(
            user.path().join("macrospace.toml"),
            format!("{header}exclude = [\"keep\"]\n"),
        )
        .unwrap();
        assert_eq!(exclude(root, user.path()), ["build-*"]);
        fs::write(config.join("config.toml"), header).unwrap();
        assert_eq!(exclude(root, user.path()), ["keep"]);

        // no `exclude`, or a config that won't read: the defaults
        assert_eq!(exclude(root, no_user), DEFAULT_EXCLUDE);
        fs::write(
            config.join("config.toml"),
            "format = \"fx-macrospace\"\nversion = 1\nexclude = [\"build-*\"]\n",
        )
        .unwrap();
        assert_eq!(exclude(root, no_user), DEFAULT_EXCLUDE);
        fs::write(config.join("config.toml"), "not [toml").unwrap();
        assert_eq!(exclude(root, no_user), DEFAULT_EXCLUDE);
        assert_eq!(found(root), pairs(&[("build-1/x", "x"), ("keep", "keep")]));
    }

    /// the default patterns, as the walk matches them
    fn defaults() -> Vec<CString> {
        DEFAULT_EXCLUDE.iter().map(|&p| CString::new(p).unwrap()).collect()
    }

    fn listed(found: Vec<MicrospaceInfo>) -> Vec<(String, String)> {
        found.into_iter().map(|item| (item.location, item.name)).collect()
    }

    /// a folder's mode, set back when dropped, so the temporary folder can be removed even when the test fails
    struct Restore(PathBuf, u32);

    impl Drop for Restore {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
        }
    }

    #[test]
    fn the_walk_opens_each_folder_from_its_parent_never_from_slash_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let closed = dir.path().join("closed");
        let root = closed.join("macro");
        microspace(&root, "a");
        microspace(&root, "b/c");
        let open = walked::dir(&root).unwrap();
        let _restore = Restore(closed.clone(), 0o755);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // the path is closed now: what opens from `/` can't reach the root
        assert!(walked::dir(&root).is_err(), "the folder above the root is closed");
        assert_eq!(
            listed(find_in(&open, "", &defaults())),
            pairs(&[("a", "a"), ("b/c", "c")]),
            "walked from the root's open handle, the closed folder above it is never opened again"
        );
    }

    #[test]
    fn a_link_on_the_way_to_the_start_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        microspace(&real, "a");
        microspace(&real, "x/y");
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        assert_eq!(listed(find_under(&real, "", &defaults())), pairs(&[("a", "a"), ("x/y", "y")]));
        assert_eq!(listed(find_under(&real.join("x"), "x", &defaults())), pairs(&[("x/y", "y")]));
        assert!(find_under(&alias, "", &defaults()).is_empty(), "a link to the start folder is not walked");
        assert!(find_under(&alias.join("x"), "x", &defaults()).is_empty(), "nor one on the path to it");
    }

    #[test]
    fn a_root_with_none_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(find(dir.path(), Path::new(NO_USER)).is_empty());
    }

    #[test]
    fn a_folder_is_listed_by_its_canonical_path_and_plain_without_a_microspace() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        microspace(&real, "ms");
        fs::create_dir_all(real.join("plain")).unwrap();
        fs::write(real.join("file"), "").unwrap();
        std::os::unix::fs::symlink(real.join("ms"), real.join("alias")).unwrap();

        let ms = real.join("ms").display().to_string();
        let alias = real.join("alias").display().to_string();
        assert_eq!(canonical_folder(&alias).unwrap(), ms);
        assert_eq!(canonical_folder(&format!("{ms}/../ms")).unwrap(), ms);
        assert!(canonical_folder("relative/path").is_err());
        assert!(canonical_folder(&real.join("missing").display().to_string()).is_err());
        assert!(canonical_folder(&real.join("file").display().to_string()).is_err());
        // the home directory, and what holds it, MICA won't open
        let home = microprotocol_util::locations::home_dir()
            .display()
            .to_string();
        for refused in ["/", home.as_str()] {
            let err = canonical_folder(refused).unwrap_err();
            assert!(err.contains("it holds the home directory"), "{err}");
        }
        assert!(holds(Path::new("/home"), Path::new("/home/user")));
        assert!(!holds(
            Path::new("/home/user/notes"),
            Path::new("/home/user")
        ));
        assert!(!holds(Path::new("/home/fe"), Path::new("/home/user")));

        let listed = folder(&ms);
        assert_eq!((listed.name.as_str(), listed.plain), ("ms", false));
        let plain = folder(&real.join("plain").display().to_string());
        assert_eq!((plain.name.as_str(), plain.plain), ("plain", true));
        assert_eq!(folder("/").name, "/");
    }
}
