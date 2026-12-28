//! Where the installed harness is: beside this program when it runs from last known good, else production's `~/.cargo/bin`.
//!
//! - the install is found from the real path of this program's own executable, never from an environment variable (`HOME` only names the folders)
//! - anything not under `~/.local/share/fx-agents/last-known-good/` behaves as production does

use std::path::{Path, PathBuf};

/// Last known good's root, under the user's home.
const LAST_KNOWN_GOOD: &str = ".local/share/fx-agents/last-known-good";

/// The installed `program`.
///
/// - Under last known good: its `bin/` path, even when the file is missing, so a missing program fails with a clear error and never runs production's.
/// - Otherwise: the one in `~/.cargo/bin` when that file exists, else `None` (the caller falls back to the bare name on `PATH`, as today).
pub fn installed_program(program: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    let (path, last_known_good) = program_for(Path::new(&home), exe.as_deref(), program);
    (last_known_good || path.is_file()).then_some(path)
}

/// The program to run by default: last known good's path when this program runs from there, else the bare `name` (found on `PATH`, as today).
pub fn default_program(name: &str) -> String {
    let home = std::env::var_os("HOME");
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    match home {
        Some(home) => match program_for(Path::new(&home), exe.as_deref(), name) {
            (path, true) => path.display().to_string(),
            (_, false) => name.to_owned(),
        },
        None => name.to_owned(),
    }
}

/// Where `program` is expected, and whether this program's real executable path is under last known good.
fn program_for(home: &Path, exe: Option<&Path>, program: &str) -> (PathBuf, bool) {
    let root = home.join(LAST_KNOWN_GOOD);
    // The executable's path is already real: compare it with the root's real path too.
    let real_root = std::fs::canonicalize(&root).unwrap_or(root);
    match exe {
        Some(exe) if exe.starts_with(&real_root) => (real_root.join("bin").join(program), true),
        _ => (home.join(".cargo/bin").join(program), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_when_the_executable_is_outside_last_known_good() {
        let home = Path::new("/h");
        for exe in [
            None,
            Some(Path::new("/h/.cargo/bin/fx-macroharness")),
            Some(Path::new("/scratch/candidate/bin/fx-macroharness")),
            Some(Path::new("/w/target/debug/fx-macroharness")),
            Some(Path::new("/h/.local/share/fx-agents/last-known-good-not/bin/x")),
        ] {
            assert_eq!(
                program_for(home, exe, "fx-microharness"),
                (PathBuf::from("/h/.cargo/bin/fx-microharness"), false),
                "{exe:?}"
            );
        }
    }

    #[test]
    fn a_test_binary_defaults_to_the_bare_name() {
        // the test executable is under target/, not last known good
        assert_eq!(default_program("fx-macromail"), "fx-macromail");
    }

    #[test]
    fn last_known_goods_bin_when_the_executable_is_under_it() {
        let home = Path::new("/h");
        let exe = Path::new("/h/.local/share/fx-agents/last-known-good/bin/fx-macroharness");
        assert_eq!(
            program_for(home, Some(exe), "fx-microharness"),
            (
                PathBuf::from("/h/.local/share/fx-agents/last-known-good/bin/fx-microharness"),
                true
            )
        );
    }

    #[test]
    fn a_symlinked_root_is_compared_by_its_real_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let home = real.join("home");
        let target = real.join("elsewhere");
        std::fs::create_dir_all(target.join("bin")).unwrap();
        std::fs::create_dir_all(home.join(".local/share/fx-agents")).unwrap();
        std::os::unix::fs::symlink(&target, home.join(LAST_KNOWN_GOOD)).unwrap();
        let exe = target.join("bin/fx-macroharness");
        assert_eq!(
            program_for(&home, Some(&exe), "fx-microharness"),
            (target.join("bin/fx-microharness"), true)
        );
    }

    const INNER: &str = "installed::tests::inner_from_last_known_good";

    /// copies the test executable into a fake home's last known good, and runs the inner test from there
    #[test]
    fn from_a_real_last_known_good_executable() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        let bin = home.join(LAST_KNOWN_GOOD).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let copy = bin.join("fx-macroharness-test");
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let out = std::process::Command::new(&copy)
            .args(["--exact", INNER, "--ignored", "--nocapture"])
            .env("HOME", &home)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the inner test didn't run: {said}");
    }

    /// run only by the test above, through the real `current_exe` under last known good
    #[test]
    #[ignore = "run from last known good by from_a_real_last_known_good_executable"]
    fn inner_from_last_known_good() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let root = std::fs::canonicalize(home.join(LAST_KNOWN_GOOD)).unwrap();
        let lkg = root.join("bin/fx-microharness");
        // the file is missing: still last known good's path, never production's
        assert!(!lkg.exists());
        assert_eq!(installed_program("fx-microharness"), Some(lkg.clone()));
        assert_eq!(
            default_program("fx-macromail"),
            root.join("bin/fx-macromail").display().to_string()
        );
        // a call site's Default carries it
        assert_eq!(
            crate::convo_copy::CommandCopier::default().program,
            lkg.display().to_string()
        );
        // both present: last known good wins over ~/.cargo/bin
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        std::fs::write(home.join(".cargo/bin/fx-microharness"), "").unwrap();
        std::fs::write(&lkg, "").unwrap();
        assert_eq!(installed_program("fx-microharness"), Some(lkg.clone()));
        assert_eq!(
            crate::convo_copy::CommandCopier::default().program,
            lkg.display().to_string()
        );
    }
}
