//! Following attached agents' files, by their packages (item 011807; the
//! design is the suite's design `2026-12-02-one-kind-of-agent-design.md`,
//! "Following the file (maha)"): every attached package (`about` set in its
//! `agent.json`) of each followed microspace, lost ones too, whatever
//! `files.toml` says
//!
//! - **The file there:** its record in `meta.json` (`file_id` and
//!   `file_hash`) is made current when the file changed (its size, or its
//!   time to the second), unless a session holds the package
//! - **The file missing past the grace** (`vanish_grace`, so a save by
//!   rename isn't read as a move): its identity is looked for on every poll
//!   (`repair::near`); the bounded search by content (`repair::ladder`) runs
//!   at once, then once a minute while it stays lost
//! - **Found, its agent not running:** the package moves beside the file
//!   (`<file>.agent`, `files::attach_package`), with the file's record read
//!   again; a view open on the file follows, and the transcript says so
//! - **Found, its agent running here in an agent session:** it moves
//!   between turns (`Move::Rename`, `hub::moving`): stopped, renamed, and
//!   resumed with the package's folder as its cwd
//! - **Found, held by another harness's agent:** it waits, and is tried again on the next poll
//! - **Not found:** nothing is written; the listing shows it lost (no file
//!   of its name beside the package), and the search goes on

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::path::Path;
use std::time::{Duration, Instant};

use super::files::file_cwd;
use super::moving::Move;
use super::Hub;
use macroharness_spaces::files::{self, Attached};
use macroharness_spaces::ident;
use macroharness_spaces::repair::{self, Ladder};
use macroharness_wire::walked;
use microprotocol_util::locations;

/// how often a lost package's file is searched for by content
pub(super) const SEARCH_EVERY: Duration = Duration::from_secs(60);

/// the attached files found missing, and when each was last searched for
/// by content, by microspace and the agent's stamp
#[derive(Default)]
pub(super) struct Following {
    missing: BTreeMap<(String, String), Instant>,
    searched: BTreeMap<(String, String), Instant>,
    /// a package that could not follow its file, by microspace, stamp and
    /// the file's new path: logged once, not every poll
    failed: BTreeSet<(String, String, String)>,
}

impl Hub {
    /// one poll of the attached packages of `microspace` (its root `dir`,
    /// its conversations `convos`); `taken_old` is true for a path the old
    /// store's `files.toml` gives another conversation
    #[allow(clippy::too_many_arguments)]
    pub(super) fn follow_packages(
        &mut self,
        microspace: &str,
        dir: &Path,
        convos: &Path,
        now: Instant,
        grace: Duration,
        exclude: &[CString],
        taken_old: &dyn Fn(&str) -> bool,
    ) {
        let attached = files::attached(convos);
        let paths: BTreeSet<String> = attached.iter().map(|package| package.path.clone()).collect();
        for package in &attached {
            let key = (microspace.to_owned(), package.stamp.clone());
            let file = dir.join(&package.path);
            if walked::is_file(&file) {
                self.following.missing.remove(&key);
                self.following.searched.remove(&key);
                if package.held {
                    self.rename_undone(microspace, &package.stamp, &package.path);
                } else {
                    record_file(dir, convos, package);
                }
                continue;
            }
            let since = *self.following.missing.entry(key.clone()).or_insert(now);
            if now < since + grace {
                continue;
            }
            let search = self
                .following
                .searched
                .get(&key)
                .is_none_or(|at| now >= *at + SEARCH_EVERY);
            let found = if search {
                self.following.searched.insert(key, now);
                let taken = |found: &str| {
                    paths.contains(found)
                        || taken_old(found)
                        || walked::kind(&dir.join(format!("{found}{}", locations::package_suffix())))
                            .is_ok()
                };
                repair::ladder(
                    dir,
                    &package.path,
                    package.file_id.as_ref(),
                    package.hash.as_ref(),
                    exclude,
                    &taken,
                )
            } else {
                repair::near(
                    dir,
                    &package.path,
                    package.file_id.as_ref(),
                    package.hash.as_ref(),
                    exclude,
                )
            };
            if let Ladder::Moved(to) = found {
                self.package_moved(microspace, dir, convos, package, &to);
            }
        }
    }

    /// an attached package's file is at `to` now: the package follows it
    /// now when no session holds it, or between turns when this harness's
    /// folder-kind session runs it; anything else holding it, it waits
    fn package_moved(&mut self, microspace: &str, dir: &Path, convos: &Path, package: &Attached, to: &str) {
        if !package.held {
            self.package_follows(microspace, dir, convos, &package.stamp, &package.path, to);
            return;
        }
        let Some(session) = self.session_on(microspace, &package.stamp) else {
            return;
        };
        self.move_waits(
            &session,
            Move::Rename {
                location: microspace.to_owned(),
                dir: dir.to_path_buf(),
                stamp: package.stamp.clone(),
                from: package.path.clone(),
                to: to.to_owned(),
            },
        );
    }

    /// the package of the agent `stamp` moves beside its file, now at `to`
    /// (from `from`): renamed `<file>.agent`, its record read from the file;
    /// a view on the file follows, and the transcript says so. False when
    /// the package can't move (a live session took it, or the file already
    /// has an agent there)
    pub(super) fn package_follows(
        &mut self,
        microspace: &str,
        dir: &Path,
        convos: &Path,
        stamp: &str,
        from: &str,
        to: &str,
    ) -> bool {
        let Some(id) = files::named(convos, stamp) else {
            return false;
        };
        let failure = (microspace.to_owned(), stamp.to_owned(), to.to_owned());
        if let Err(err) = files::write_about(convos, &id, &files::linked(dir, to)) {
            if self.following.failed.insert(failure) {
                tracing::warn!("can't follow {from} to {to}: {err}");
            }
            return false;
        }
        self.following.failed.remove(&failure);
        self.following.missing.remove(&(microspace.to_owned(), stamp.to_owned()));
        self.following.searched.remove(&(microspace.to_owned(), stamp.to_owned()));
        if let Some(id) = files::named(convos, stamp) {
            self.note_move(convos, &id, &format!("The file moved: {from} to {to}"));
        }
        for session in self.sessions_on(microspace, from) {
            self.restart_view(&session, to);
        }
        true
    }

    /// a `Move::Rename` taken at its agent's exit: the package follows its
    /// file, and the agent starts again with the package's folder as its
    /// cwd (where it was, when the package couldn't move)
    pub(super) fn renamed_exit(&mut self, session: &str, code: Option<i32>, found: Move) {
        let Move::Rename {
            location,
            dir,
            stamp,
            from,
            to,
        } = found
        else {
            return;
        };
        let convos = self.convos(&location, &dir);
        // the file back where it was by now: the agent restarts in place
        let place = (walked::is_file(&dir.join(&to))
            && self.package_follows(&location, &dir, &convos, &stamp, &from, &to))
        .then(|| (location, file_cwd(&dir, &to)));
        self.restart_to(session, Some(code), false, place);
    }
}

/// an attached file's record made current, when its size or time say it
/// changed (or it has no hash yet); written only when it differs
fn record_file(dir: &Path, convos: &Path, package: &Attached) {
    let file = dir.join(&package.path);
    if package
        .hash
        .as_ref()
        .is_some_and(|hash| !ident::changed_since(&file, hash))
    {
        return;
    }
    let linked = files::linked(dir, &package.path);
    if files::about(convos, &package.id) == linked {
        return;
    }
    if let Err(err) = files::write_about(convos, &package.id, &linked) {
        tracing::warn!("can't record {}: {err}", package.path);
    }
}
