//! fx-macroharness's session kinds that run beside a window's terminals: the agent (`agent`),
//! the mover (`mover`), the viewer (`viewer`), the editor (`editor`), the resume queue
//! (`resume`), the audit trail (`audit`) and the declared processes (`declared`); and the age-out of the old Reports folder
//! (`old_reports`), which the audit's keeper runs beside its trim.

pub mod agent;
pub mod audit;
pub mod declared;
pub mod editor;
pub mod mover;
pub mod old_reports;
pub mod resume;
pub mod secrets;
pub mod trace;
pub mod viewer;
