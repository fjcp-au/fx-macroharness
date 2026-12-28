//! Keeping the Mac awake through the hub (`hub::keepawake`): the assertion
//! taken while an agent works or is set to Stay Awake, let go after the idle
//! wait or at once with the config key off, and left alone by an agent that
//! idles. The gauge's stub counts the takes and the releases.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use microprotocol::ui_events::UsageLimits;

use super::*;

const AGENT: &str = "2026-12-15-100000+0800";

/// what the hub asks of the assertion, and the battery, as a test sets it
#[derive(Clone, Default)]
pub(super) struct FakeAwake {
    holds: Arc<AtomicUsize>,
    releases: Arc<AtomicUsize>,
    battery: Arc<Mutex<Option<Battery>>>,
    refuse: Arc<AtomicBool>,
}

impl Gauge for FakeAwake {
    fn usage(&self, _state_dir: &Path) -> Vec<UsageLimits> {
        Vec::new()
    }

    fn battery(&self) -> Option<Battery> {
        *self.battery.lock().unwrap()
    }

    fn awake(&self, hold: bool) -> Result<(), String> {
        if hold && self.refuse.load(Ordering::SeqCst) {
            return Err("refused".into());
        }
        let counter = if hold { &self.holds } else { &self.releases };
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl FakeAwake {
    pub(super) fn holds(&self) -> usize {
        self.holds.load(Ordering::SeqCst)
    }

    pub(super) fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

fn rig(awake: &FakeAwake) -> Rig {
    Rig::gauged(
        tempfile::tempdir().unwrap(),
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.keep_awake = true;
        },
        Some(Box::new(awake.clone())),
    )
}

/// an agent mid-turn
fn working(rig: &Rig) -> Fake {
    let (_session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"a.agent-test","stamp":AGENT}));
    mica.says(json!({"type":"title","activity":"working"}));
    mica
}

fn at_prompt() -> Value {
    json!({"type":"prompt","percent":3,"time":"t","provider":"p","conversation":AGENT,"cache_expires_at":null})
}

#[test]
fn a_working_agent_takes_the_assertion_once_and_idle_lets_it_go_after_the_wait() {
    let awake = FakeAwake::default();
    let rig = rig(&awake);
    let mica = working(&rig);
    wait_for("the assertion taken", || awake.holds() == 1);
    assert_eq!(awake.releases(), 0);
    // its turn ends and it is at its prompt: idle, so nothing holds and the idle wait runs
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(at_prompt());
    wait_for("the assertion let go", || awake.releases() == 1);
    assert_eq!(awake.holds(), 1);
    rig.shutdown();
}

#[test]
fn an_agent_that_only_idles_never_takes_it() {
    let awake = FakeAwake::default();
    let rig = rig(&awake);
    let (_session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"a.agent-test","stamp":AGENT}));
    mica.says(at_prompt());
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!((awake.holds(), awake.releases()), (0, 0));
    rig.shutdown();
}

#[test]
fn an_agent_set_to_stay_awake_holds_while_idle() {
    let awake = FakeAwake::default();
    let rig = rig(&awake);
    let (_session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"a.agent-test","stamp":AGENT}));
    mica.says(at_prompt());
    mica.says(json!({"type":"meta-changed","stay_awake":true}));
    wait_for("the assertion taken", || awake.holds() == 1);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(awake.releases(), 0);
    rig.shutdown();
}

#[test]
fn the_key_off_takes_nothing() {
    let awake = FakeAwake::default();
    let rig = Rig::gauged(
        tempfile::tempdir().unwrap(),
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.keep_awake = false;
        },
        Some(Box::new(awake.clone())),
    );
    let _mica = working(&rig);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(awake.holds(), 0);
    rig.shutdown();
}

#[test]
fn a_low_battery_lets_it_go_and_a_refused_assertion_is_not_held() {
    let awake = FakeAwake::default();
    *awake.battery.lock().unwrap() = Some(Battery { percent: 10, on_ac: false });
    let rig = rig(&awake);
    let _mica = working(&rig);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(awake.holds(), 0, "a low battery holds nothing");
    // charging again: held
    *awake.battery.lock().unwrap() = Some(Battery { percent: 10, on_ac: true });
    wait_for("held on charge", || awake.holds() == 1);
    rig.shutdown();

    let refusing = FakeAwake::default();
    refusing.refuse.store(true, Ordering::SeqCst);
    let rig = self::rig(&refusing);
    let _mica = working(&rig);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!((refusing.holds(), refusing.releases()), (0, 0));
    refusing.refuse.store(false, Ordering::SeqCst);
    wait_for("taken once the Mac allows it", || refusing.holds() == 1);
    rig.shutdown();
}
