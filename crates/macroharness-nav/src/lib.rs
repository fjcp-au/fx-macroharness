//! The navigation tree's builder (docs/technical-design.md, "The navigation
//! tree's builder"; the suite's design repo's
//! `docs/2026-12-03-maha-builds-the-tree-design.md`, "maha's builder and
//! hub"): pure functions from what the hub holds to the rows of `nav-root`
//! and `nav-microspace` ([`macroharness_wire::nav`]). No I/O: the hub hands
//! in the microspaces, the conversations, its agent sessions' shells, the
//! scheduled prompts, the open files and where
//! each terminal sits; a level's folder entries and ignored paths.
//!
//! - **[`root`]:** the folders on the way to the microspaces, each
//!   microspace a leaf, and the terminals in no microspace; the root's
//!   children, with no node for the root
//! - **[`microspace`]:** one microspace's rows: its agents and the
//!   terminals, and the directories and files that hold them, each agent
//!   placed once per build
//! - **[`split`]:** the terminals by the microspace holding them
//! - **[`level`]:** one open row's children for `nav-level`: the outline's
//!   rows there merged with the folder's entries on disk, hidden rows marked
//!   or left out, at most `LEVEL_CAP` rows
//! - **The order:** every list is one list in Finder's order by label, ties
//!   by key, every kind together ([`natural`])

mod level;
mod order;
mod root;
mod rows;
mod terminals;

pub use level::{level, At, Entry, Level, LevelInput};
pub use order::natural;
pub use root::{root, Harness};
pub use rows::{microspace, Live, Microspace, OpenFile};
pub use terminals::{holder, split, terminal_node, Terminal};
