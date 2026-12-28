//! `make-microspace` through the hub, with a fake maker the test finishes
//! by hand: the reply, the mover's restart, every client told, the
//! refusals, and a failure; `list-folders` browsing for a folder to make.

use std::sync::{Arc, Mutex};

use super::*;
use macroharness_spaces::make::{Failure, MakeDone, Maker, Plan};
use macroharness_wire::wire::{FolderInfo, MicrospaceInfo};

/// keeps each plan it is given, with its `done`, for the test to finish
#[derive(Clone, Default)]
pub(super) struct FakeMaker(Arc<Mutex<Vec<Made>>>);

/// a plan, and its `done` until the test finishes it
type Made = (Plan, Option<MakeDone>);

impl Maker for FakeMaker {
    fn make(&mut self, plan: Plan, done: MakeDone) {
        self.0.lock().unwrap().push((plan, Some(done)));
    }
}

impl FakeMaker {
    pub(super) fn plans(&self) -> Vec<Plan> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(plan, _)| plan.clone())
            .collect()
    }

    /// the `index`th make is over
    pub(super) fn finish(&self, index: usize, result: Result<(), Failure>) {
        let done = self.0.lock().unwrap()[index]
            .1
            .take()
            .expect("not finished");
        done(result);
    }
}

fn make(client: &Watcher, location: &str, address: Option<&str>) {
    let mut request = json!({"type":"make-microspace","req":"m","location":location});
    if let Some(address) = address {
        request["address"] = address.into();
    }
    client.send(request);
}

fn item(location: &str, name: &str) -> MicrospaceInfo {
    MicrospaceInfo {
        location: location.into(),
        name: name.into(),
        ..MicrospaceInfo::default()
    }
}

#[test]
fn any_client_makes_a_folder_a_microspace_and_every_client_is_told() {
    let rig = Rig::new();
    let a = rig.client();
    let mover = rig.mover(&a);
    let phone = rig.remote();
    let code = rig.root.path().join("Code Base");
    std::fs::create_dir_all(&code).unwrap();

    make(&phone, "Code Base", None);
    wait_for("the plan", || !rig.maker.plans().is_empty());
    assert_eq!(
        rig.maker.plans(),
        [Plan {
            location: "Code Base".into(),
            dir: code.clone(),
            address: "codebase".into(),
            microspace: true,
        }]
    );
    phone.quiet();

    // the inits made it
    std::fs::create_dir_all(code.join(".microspace/mail")).unwrap();
    rig.maker.finish(0, Ok(()));
    assert_eq!(
        phone.next(),
        Outbound::MicrospaceMade {
            req: Some("m".into()),
            location: "Code Base".into(),
            address: "codebase".into()
        }
    );
    let listed = Outbound::MicrospacesChanged {
        items: vec![item("Code Base", "Code Base"), item("ms", "ms")],
    };
    assert_eq!(phone.next(), listed);
    assert_eq!(a.next(), listed);
    wait_for("the mover's restart", || {
        mover
            .received()
            .contains(&r#"{"type":"restart"}"#.to_owned())
    });
}

#[test]
fn an_address_given_is_used_and_a_half_made_one_gets_its_microbox() {
    let rig = Rig::new();
    let a = rig.client();
    // `ms` is a microspace with no microbox
    make(&a, "ms", Some("Mine"));
    wait_for("the plan", || !rig.maker.plans().is_empty());
    let plan = &rig.maker.plans()[0];
    assert_eq!((plan.address.as_str(), plan.microspace), ("mine", false));
}

#[test]
fn a_make_is_refused_with_a_reason_and_runs_nothing() {
    let rig = Rig::new();
    let a = rig.client();
    std::fs::create_dir_all(rig.root.path().join("code/sub")).unwrap();
    make(&a, "file", None);
    assert_eq!(a.error(), "file isn't a folder");
    make(&a, ".", None);
    assert_eq!(a.error(), "the macrospace root can't be a microspace");
    make(&a, "code", Some("fx-code"));
    assert!(a.error().contains("letters and digits only"));

    // one at a time in a part of the tree
    make(&a, "code", None);
    wait_for("the plan", || !rig.maker.plans().is_empty());
    make(&a, "code/sub", None);
    assert_eq!(a.error(), "code is being made a microspace: wait for it");
    make(&a, "code", None);
    assert_eq!(a.error(), "code is being made a microspace: wait for it");
    assert_eq!(rig.maker.plans().len(), 1);

    // over: the next may go
    rig.maker.finish(
        0,
        Err(Failure {
            message: "the address code is taken already, by /x: give another".into(),
            changed: false,
        }),
    );
    let Outbound::Error { req, message, .. } = a.next() else {
        panic!("not an error")
    };
    assert_eq!(req.as_deref(), Some("m"));
    assert!(message.contains("taken already"));
    a.quiet(); // nothing changed: no list
    make(&a, "code/sub", None);
    wait_for("the next plan", || rig.maker.plans().len() == 2);
}

#[test]
fn a_half_made_microspace_is_told_as_a_failure_and_a_new_list() {
    let rig = Rig::new();
    let a = rig.client();
    std::fs::create_dir_all(rig.root.path().join("app")).unwrap();
    make(&a, "app", None);
    wait_for("the plan", || !rig.maker.plans().is_empty());
    std::fs::create_dir_all(rig.root.path().join("app/.microspace")).unwrap();
    rig.maker.finish(
        0,
        Err(Failure {
            message: "app is a microspace, but its microbox wasn't made".into(),
            changed: true,
        }),
    );
    assert!(a.error().contains("its microbox wasn't made"));
    assert!(matches!(a.next(), Outbound::MicrospacesChanged { .. }));
}

#[test]
fn an_anonymous_harness_makes_none() {
    let rig = Rig::with(|settings| settings.anonymous = true);
    let a = rig.client();
    make(&a, "ms", None);
    assert!(a
        .error()
        .contains("an anonymous harness makes no microspaces"));
    a.send(json!({"type":"list-folders","req":"f"}));
    assert!(a
        .error()
        .contains("an anonymous harness makes no microspaces"));
}

#[test]
fn any_client_browses_the_folders_for_one_to_make() {
    let rig = Rig::new();
    let phone = rig.remote();
    std::fs::create_dir_all(rig.root.path().join("Code Base")).unwrap();
    std::fs::create_dir_all(rig.root.path().join("done/.microspace")).unwrap();
    std::fs::create_dir_all(rig.root.path().join("done/.microspace/mail")).unwrap();
    phone.send(json!({"type":"list-folders","req":"f"}));
    let folder = |name: &str, reason: Option<&str>| FolderInfo {
        name: name.into(),
        location: name.into(),
        eligible: reason.is_none(),
        reason: reason.map(str::to_owned),
    };
    assert_eq!(
        phone.next(),
        Outbound::Folders {
            req: Some("f".into()),
            location: ".".into(),
            folders: vec![
                folder("Code Base", None),
                folder("done", Some("done is a microspace already")),
                // a microspace with no microbox: make-microspace finishes it
                folder("ms", None),
            ]
        }
    );
    phone.send(json!({"type":"list-folders","req":"f","location":"ms"}));
    let Outbound::Folders { folders, .. } = phone.next() else {
        panic!("not folders")
    };
    assert_eq!(
        folders[0].reason.as_deref(),
        Some("ms/docs is inside the microspace ms: a microspace holds no other")
    );
    phone.send(json!({"type":"list-folders","req":"f","location":"file"}));
    assert_eq!(phone.error(), "file isn't a folder");
}
