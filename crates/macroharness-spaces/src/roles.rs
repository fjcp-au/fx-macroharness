//! The roles the levels define (135630): a role is a folder `roles/<role>/`
//! (or `roles.local/<role>/`) in the user's config, the macrospace's
//! `.macrospace/` or the microspace's `.microspace/`; MICA loads what it
//! holds for an agent of that role. `start-agent` takes any role name, and
//! warns of one that no level defines, since nothing extra loads for it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use microprotocol_sandbox::config_tiers;

/// the folders that hold the roles at one level, broadest first
const ROLE_FOLDERS: &[&str] = &["roles", "roles.local"];

/// the config folders an agent in `microspace` reads, broadest first:
/// `$(user-config)`, the macrospace's `.macrospace/` (none when anonymous)
/// and the microspace's `.microspace/`, each preceded by its `[level] packages` folders (050103).
/// The packages are read by mitp's `level_packages` (each level's `config.toml`, then `config.local.toml`),
/// so MICA and maha agree; a missing package folder is an error naming the key and the file
pub fn levels(user_config: &Path, macrospace: Option<&Path>, microspace: &Path) -> Result<Vec<PathBuf>, String> {
    let user = user_config.to_path_buf();
    let macro_config = macrospace.map(|root| root.join(".macrospace"));
    let micro = microspace.join(".microspace");
    let packages = config_tiers::level_packages(&user, macro_config.as_deref(), &micro)?;
    let mut levels = packages.user;
    levels.push(user);
    if let Some(dir) = macro_config {
        levels.extend(packages.macrospace);
        levels.push(dir);
    }
    levels.extend(packages.microspace);
    levels.push(micro);
    Ok(levels)
}

/// every role the `levels` define, by name, sorted
pub fn defined(levels: &[PathBuf]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for folder in levels.iter().flat_map(|level| ROLE_FOLDERS.iter().map(move |kind| level.join(kind))) {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

/// the refusal of a role no level defines, naming the ones that are; none
/// when `role` is defined, or empty (no role)
pub fn refusal(role: &str, levels: &[PathBuf]) -> Option<String> {
    if role.is_empty() {
        return None;
    }
    let known = defined(levels);
    if known.contains(role) {
        return None;
    }
    let listed = if known.is_empty() {
        "none".to_owned()
    } else {
        known.into_iter().collect::<Vec<_>>().join(", ")
    };
    Some(format!(
        "no level defines the role {role:?} (no roles/{role}/ folder), so the agent would load no role \
         instructions; the defined roles: {listed}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(level: &Path, kind: &str, name: &str) {
        std::fs::create_dir_all(level.join(kind).join(name)).unwrap();
    }

    #[test]
    fn a_role_at_any_level_is_defined() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, macro_root, micro) = (tmp.path().join("u"), tmp.path().join("m"), tmp.path().join("m/s"));
        let levels = levels(&user, Some(&macro_root), &micro).unwrap();
        role(&user, "roles", "designer");
        role(&user, "roles.local", "tester");
        role(&macro_root.join(".macrospace"), "roles", "leadarch");
        role(&micro.join(".microspace"), "roles.local", "engineer");
        let names: Vec<_> = defined(&levels).into_iter().collect();
        assert_eq!(names, ["designer", "engineer", "leadarch", "tester"]);
        for name in names {
            assert_eq!(refusal(&name, &levels), None, "{name}");
        }
    }

    #[test]
    fn an_undefined_role_is_refused_with_the_defined_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let levels = levels(&tmp.path().join("u"), None, &tmp.path().join("s")).unwrap();
        let none = refusal("planner", &levels).expect("a refusal");
        assert!(none.contains("\"planner\"") && none.ends_with("the defined roles: none"), "{none}");
        role(&tmp.path().join("u"), "roles", "designer");
        std::fs::write(tmp.path().join("u/roles/notes.md"), "a file, not a role").unwrap();
        let some = refusal("planner", &levels).expect("a refusal");
        assert!(some.ends_with("the defined roles: designer"), "{some}");
    }

    #[test]
    fn a_role_only_in_a_package_is_defined_and_a_missing_package_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, micro) = (tmp.path().join("u"), tmp.path().join("s"));
        let (package, micro_package) = (tmp.path().join("pkg"), tmp.path().join("pkg2"));
        role(&package, "roles", "wowrole");
        role(&micro_package, "roles.local", "other-role");
        role(&user, "roles", "own");
        // the user's list is in its `config.toml`, the microspace's in `config.local.toml`: mitp's files
        let list = |dir: &Path| format!("[level]\npackages = [{:?}]\n", dir.display().to_string());
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("config.toml"), list(&package)).unwrap();
        let conf = micro.join(".microspace");
        std::fs::create_dir_all(&conf).unwrap();
        let local = conf.join("config.local.toml");
        std::fs::write(&local, list(&micro_package)).unwrap();
        let found = levels(&user, None, &micro).unwrap();
        let names: Vec<_> = defined(&found).into_iter().collect();
        assert_eq!(names, ["other-role", "own", "wowrole"]);
        assert_eq!(refusal("wowrole", &found), None);
        std::fs::write(&local, "[level]\npackages = [\"/no/such/folder\"]\n").unwrap();
        let detail = levels(&user, None, &micro).unwrap_err();
        assert!(detail.contains("[level] packages") && detail.contains("config.local.toml"), "{detail}");
    }

    #[test]
    fn no_role_is_no_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(refusal("", &levels(tmp.path(), None, tmp.path()).unwrap()), None);
    }
}
