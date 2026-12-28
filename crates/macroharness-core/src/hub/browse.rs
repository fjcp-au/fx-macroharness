//! The hub's browse requests (fx-microprotocol's `docs/browse.md`):
//! `list-dir` and `conversation-history`, read from disk and answered to the
//! requester alone. The window's bounds are its macrospace, or (anonymous)
//! its listed folders, and the scratch macrospace beside them; a location
//! resolves as every other request's does (`locate`).

use microprotocol::browse::{Refusal, Reply};

use super::*;
use macroharness_spaces::browse as read;
use macroharness_spaces::browse::Refused;

impl Hub {
    /// what a request may reach: the macrospace (or the listed folders), and
    /// the scratch macrospace
    fn browse_bounds(&self) -> Vec<PathBuf> {
        let mut bounds: Vec<PathBuf> = if self.settings.anonymous {
            self.folders.iter().map(PathBuf::from).collect()
        } else {
            vec![self.settings.root.clone()]
        };
        bounds.push(self.settings.scratch.clone());
        bounds
    }

    /// a location the window serves, as its directory
    fn browse_base(&self, microspace: &str) -> Result<(String, PathBuf), Refused> {
        self.locate(microspace)
            .map_err(|message| (Refusal::Outside, message))
    }

    /// the directory of the conversation `name`: in `microspace`, or in the
    /// one microspace of the window that holds it
    fn browse_conversation(
        &self,
        name: &str,
        microspace: Option<&str>,
    ) -> Result<PathBuf, Refused> {
        let plain = !name.is_empty()
            && !name.contains(['/', '\0'])
            && !name.starts_with('.')
            && microprotocol_util::clock::parse_stamp(conversations::stamp(name)).is_some();
        if !plain {
            return Err((Refusal::NotFound, format!("no conversation {name:?}")));
        }
        // by its whole name, else by its stamp alone (as a file session's
        // summary names it); else a package's, by its stamp
        let held = |location: &str, dir: &Path| {
            let convos = self.convos(location, dir);
            let paths = microharness_convos::Store::new(&convos).paths();
            let named = |path: &&PathBuf| path.file_name().is_some_and(|found| found == name);
            let stamped = |path: &&PathBuf| {
                path.file_name()
                    .and_then(|found| found.to_str())
                    .is_some_and(|found| conversations::stamp(found) == name)
            };
            paths
                .iter()
                .find(named)
                .or_else(|| paths.iter().find(stamped))
                .cloned()
                .or_else(|| {
                    conversations::store_in(&convos)
                        .resolve(conversations::stamp(name))
                        .ok()
                        .filter(|path| path.is_dir())
                })
        };
        let found = match microspace {
            Some(asked) => {
                let (location, dir) = self.browse_base(asked)?;
                held(&location, &dir).ok_or_else(|| {
                    (
                        Refusal::NotFound,
                        format!("{location} holds no conversation {name}"),
                    )
                })?
            }
            None => {
                let mut holders: Vec<(String, PathBuf)> = self
                    .microspaces()
                    .into_iter()
                    .filter_map(|item| {
                        let (location, dir) = self.locate(&item.location).ok()?;
                        let found = held(&location, &dir)?;
                        Some((location, found))
                    })
                    .collect();
                match holders.len() {
                    0 => {
                        return Err((Refusal::NotFound, format!("no conversation {name}")));
                    }
                    1 => holders.remove(0).1,
                    _ => {
                        let places: Vec<String> =
                            holders.into_iter().map(|(location, _)| location).collect();
                        return Err((
                            Refusal::NotFound,
                            format!(
                                "conversation {name} is in more than one microspace ({}): name one",
                                places.join(", ")
                            ),
                        ));
                    }
                }
            }
        };
        // no link is followed (the walk refuses one, naming where it leads);
        // a plain folder's conversations are in MICA's state dir
        let mut bounds = self.browse_bounds();
        bounds.push(self.settings.state_dir.join("anonymous"));
        let bounds = read::real_bounds(bounds.iter().map(PathBuf::as_path));
        match macroharness_wire::walked::real(&found) {
            Ok(real) if read::within(&bounds, &real) => Ok(found),
            Ok(_) => Err((
                Refusal::Outside,
                format!("conversation {name} is outside the macrospace"),
            )),
            Err(err) => match macroharness_wire::walked::link_refused(&err) {
                Some(link) => Err((
                    Refusal::Outside,
                    format!(
                        "conversation {name} is a link (to {})",
                        link.target.display()
                    ),
                )),
                None => Err((Refusal::Failed, format!("conversation {name}: {err}"))),
            },
        }
    }

    fn browsed(&mut self, client: ClientId, req: Option<String>, reply: Reply) -> Handled {
        let out = match reply {
            Reply::DirListing {
                microspace,
                path,
                entries,
            } => Outbound::DirListing {
                req,
                microspace,
                path,
                entries,
            },
            Reply::HistoryPage {
                conversation,
                entries,
                before,
                more,
            } => Outbound::HistoryPage {
                req,
                conversation,
                entries,
                before,
                more,
            },
            Reply::BrowseRefused { reason, message } => Outbound::BrowseRefused {
                req,
                reason,
                message,
            },
        };
        self.clients.send(client, out);
        Ok(())
    }

    /// `list-dir`: the entries of `path` below the base `microspace`
    pub(super) fn list_dir(
        &mut self,
        client: ClientId,
        req: Option<String>,
        microspace: &str,
        path: &str,
        dot_files: bool,
    ) -> Handled {
        let listed = self.browse_base(microspace).and_then(|(location, dir)| {
            read::list_dir(&self.browse_bounds(), &dir, path, dot_files).map(|(path, entries)| {
                Reply::DirListing {
                    microspace: location,
                    path,
                    entries,
                }
            })
        });
        self.browsed(client, req, listed.unwrap_or_else(read::refused))
    }

    /// `conversation-history`: a page of the conversation's current segment
    pub(super) fn conversation_history(
        &mut self,
        client: ClientId,
        req: Option<String>,
        conversation: &str,
        microspace: Option<&str>,
        before: Option<&str>,
        limit: u64,
    ) -> Handled {
        // an old agent folder is named for its conversation; a package's
        // record is its `conversation/`, so the name asked for names it
        let page = self
            .browse_conversation(conversation, microspace)
            .and_then(|dir| {
                let folder = dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| {
                        microprotocol_util::clock::parse_stamp(conversations::stamp(name))
                            .is_some()
                    })
                    .unwrap_or(conversation)
                    .to_owned();
                read::history(&dir, &folder, before, limit)
            });
        self.browsed(client, req, page.unwrap_or_else(read::refused))
    }
}
