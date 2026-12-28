//! fx-macroharness's wire: the harness's own protocol, and what a session
//! kind gives the hub.
//!
//! - `wire`: the harness's own protocol (docs/protocol.md)
//! - `kind`: what a session kind gives the hub
//! - `host`: the Mac it runs on, as `hello` names it
//! - `nav`: the navigation tree's nodes (`nav-root`, `nav-microspace`)
//! - `processes`: the declared processes' rows (`processes`)
//! - `log`: the old log files (`harness.log`, `catch-up.log`, the tmp
//!   sweeps' record) moved into the suite's logs
//! - `workers`: the shells' worker ids, and the times maha writes

pub mod host;
pub mod kind;
pub mod log;
pub mod nav;
pub mod processes;
pub mod walked;
pub mod wire;
pub mod workers;
