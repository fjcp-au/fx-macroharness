//! fx-macroharness's microspaces on disk: the config (`config`), the sweep that finds them
//! (`sweep`, `microspaces`), and making, browsing and clearing what they hold (`make`, `scratch`,
//! `conversations`, `files`, `browse`, `convo_delete`, `convo_archive`), what an agent will start with (`starts`), the roles the levels define (`roles`), the active Claude account (`account_switch`), the declared processes (`processes`), finding a moved file or folder again (`ident`, `repair`), what git ignores (`ignored`), and where a link or an alias leads (`leads`).

pub mod account_switch;
pub mod agents;
pub mod auto_archive;
pub mod browse;
pub mod config;
pub mod conversations;
pub mod convo_archive;
pub mod convo_copy;
pub mod convo_delete;
pub mod convo_rename;
pub mod emergency_switch;
pub mod files;
pub mod ident;
pub mod ignored;
pub mod installed;
pub mod leads;
pub mod make;
pub mod microspaces;
pub mod processes;
pub mod repair;
pub mod roles;
pub mod launch;
pub mod scratch;
pub mod starts;
pub mod sweep;
