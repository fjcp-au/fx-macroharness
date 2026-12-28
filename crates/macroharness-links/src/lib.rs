//! fx-macroharness's links to the outside, above the hub: sharing over HTTP (`net`), and the
//! stdio link to macroscope, which is also the harness's lifetime (`stdio`), and the headless
//! harness, which serves over loopback alone and lives until it is told to stop (`headless`).

pub mod headless;
pub mod net;
pub mod stdio;

use macroharness_core::hub;
