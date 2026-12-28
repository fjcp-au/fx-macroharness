//! A `queue` line goes ahead of other clients' lines, never of its own client's (175626)

use std::collections::VecDeque;
use std::time::Instant;

use super::super::priority::first;
use super::super::{Hub, HubMsg, Settings};
use super::FakeSpawner;

fn line(client: u64, text: &str) -> HubMsg {
    HubMsg::Line {
        client,
        line: text.to_owned(),
        at: Instant::now(),
    }
}

const RESCAN: &str = r#"{"type":"rescan","location":"ms"}"#;
const QUEUE: &str = r#"{"type":"queue","agent":"a","text":"hi"}"#;

#[test]
fn a_queue_line_jumps_other_clients_lines() {
    let waiting = VecDeque::from([line(1, RESCAN), line(1, RESCAN), line(2, QUEUE)]);
    assert_eq!(first(&waiting), Some(2));
}

#[test]
fn a_queue_line_stays_behind_its_own_clients_earlier_line() {
    let waiting = VecDeque::from([line(2, RESCAN), line(1, RESCAN), line(2, QUEUE)]);
    assert_eq!(first(&waiting), Some(0));
}

#[test]
fn a_queue_line_stays_behind_a_message_that_is_not_a_client_line() {
    let waiting = VecDeque::from([HubMsg::Lost { client: 1 }, line(2, QUEUE)]);
    assert_eq!(first(&waiting), Some(0));
}

#[test]
fn a_queue_line_never_goes_ahead_of_an_earlier_queue_line() {
    let waiting = VecDeque::from([line(1, RESCAN), line(1, QUEUE), line(2, QUEUE)]);
    assert_eq!(first(&waiting), Some(0));
    let waiting = VecDeque::from([line(3, RESCAN), line(1, QUEUE), line(2, QUEUE)]);
    assert_eq!(first(&waiting), Some(1));
}

/// what the run loop read ahead is still there for the shutdown wait: an exit
/// held in `waiting` behind a shutdown reaches the wait's reader
#[test]
fn a_message_read_ahead_is_handed_on_by_the_one_reader() {
    let root = tempfile::tempdir().unwrap();
    let settings = Settings::new(root.path());
    let (mut hub, _handle) = Hub::new(settings, Box::new(FakeSpawner::default()));
    hub.waiting.push_back(HubMsg::Shutdown);
    hub.waiting.push_back(HubMsg::Exited {
        session: "s1".into(),
        code: Some(0),
    });
    assert!(matches!(
        hub.next_message(std::time::Duration::ZERO),
        Ok(HubMsg::Shutdown)
    ));
    assert!(matches!(
        hub.next_message(std::time::Duration::ZERO),
        Ok(HubMsg::Exited { .. })
    ));
}

#[test]
fn other_lines_and_an_empty_queue_keep_their_order() {
    assert_eq!(first(&VecDeque::from([line(1, RESCAN), line(2, RESCAN)])), Some(0));
    assert_eq!(first(&VecDeque::new()), None);
}
