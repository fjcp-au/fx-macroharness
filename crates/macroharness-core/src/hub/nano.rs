//! `audit-nano` (mitp 6.1.0): the phone's nanoagents' entries, up the
//! `audit` session. The hub checks the frame's shape (all or none:
//! `Nano::shape_error`) and names its sender (`remote`, from the client's
//! connection); the keeper writes it, once across every maha of the Mac
//! (`macroharness_sessions::audit::nano`), and answers the sender alone
//! with `audit-nano` and its `nano_seq`, or an `audit-error` of `kind`
//! `nano`
//!
//! - **No `client_name`:** no client names itself to maha, so the entries
//!   carry `client` (`phone`), `remote` and `client_id`, as `audit-notified`'s
//!   do

use serde_json::Value;

use macroharness_sessions::audit::{self, nano::Origin};
use macroharness_wire::kind::{ClientId, Delivery, Route};
use microprotocol::audit::{Input, Refused};

use super::Hub;

impl Hub {
    /// an `audit-nano` line to the audit session `session`: handed to the
    /// keeper, or refused to `client` alone
    pub(super) fn audit_nano(&mut self, client: ClientId, session: &str, payload: &Value) {
        let frame = match serde_json::from_value::<Input>(payload.clone()) {
            Ok(Input::Nano(frame)) => Ok(frame),
            Ok(_) => Err("not an audit-nano".to_owned()),
            Err(err) => Err(format!("can't read the entries: {err}")),
        };
        let frame = frame.and_then(|frame| match frame.shape_error() {
            Some(shape) => Err(shape.to_owned()),
            None => Ok(frame),
        });
        match frame {
            Ok(frame) => {
                let remote = self.clients.0.get(&client).is_some_and(|c| c.remote);
                let from = Origin {
                    client_id: frame.client_id,
                    remote,
                };
                self.audit.nano(client, from, frame.entries);
            }
            Err(detail) => self.tell(
                session,
                vec![Delivery {
                    to: Route::Only(client),
                    payload: audit::refusal(Refused::Nano, detail),
                }],
            ),
        }
    }
}
