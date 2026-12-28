//! Reminders: what the hub's `schedules` reads and says.
//!
//! - **The file:** an agent's own `reminders.json`, in its package, `{"version": 1, "reminders":
//!   [...]}`; the toolbox alone writes it (`fx-microtoolbox reminders ...`), so it is only read here
//! - **The old store:** a microspace's `.microspace/schedules.json`, from before reminders; read
//!   once, to move its entries into their agents' packages, then renamed [`MIGRATED`]
//! - **The listing entry** a reminder makes ([`listing`]), and **the text** its run says to the
//!   agent ([`run_text`])
//!
//! The schedule forms and the time maths are `microprotocol::scheduled_prompt`'s.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use microprotocol::scheduled_prompt::{ReminderCall, Schedule, ScheduledPrompt};

/// an agent's reminders, in its package
pub const FILE: &str = "reminders.json";
/// the old microspace store, in its config directory
pub const OLD_FILE: &str = "schedules.json";
/// what the old store is renamed to once its entries have moved
pub const MIGRATED: &str = "schedules.json.migrated";
/// the reminders file's format
const VERSION: u32 = 1;

/// one reminder, as its agent's file holds it
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reminder {
    pub id: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub schedule: Schedule,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub next_due: String,
    #[serde(default)]
    pub last_ran: Option<String>,
    /// the tool call it makes instead of saying its prompt (a call reminder)
    #[serde(default)]
    pub call: Option<ReminderCall>,
    /// its call's timeout in seconds (absent: the default)
    #[serde(default)]
    pub timeout: Option<u64>,
    /// its call's last exit code (`-1`: a timeout or a lost run)
    #[serde(default)]
    pub last_exit: Option<i32>,
    /// off (`false`) while the human has switched it off: never fired (absent: on)
    #[serde(default = "on")]
    pub enabled: bool,
}

fn on() -> bool {
    true
}

impl Default for Reminder {
    fn default() -> Self {
        Self {
            id: String::new(),
            prompt: String::new(),
            label: String::new(),
            schedule: Schedule::default(),
            created: String::new(),
            next_due: String::new(),
            last_ran: None,
            call: None,
            timeout: None,
            last_exit: None,
            enabled: true,
        }
    }
}

/// the reminders file
#[derive(Deserialize)]
struct ReminderFile {
    version: u32,
    #[serde(default)]
    reminders: Vec<Reminder>,
}

/// an agent's reminders, from its package; none when there is no file. An unreadable file, or
/// one of another version, gives none too, and the second value says why; it is left where it
/// is, for the toolbox to deal with
pub fn read(package: &Path) -> (Vec<Reminder>, Option<String>) {
    let path = package.join(FILE);
    let why = match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<ReminderFile>(&text) {
            Ok(file) if file.version == VERSION => return (file.reminders, None),
            Ok(file) => format!("version {}, not {VERSION}", file.version),
            Err(err) => err.to_string(),
        },
        Err(err) if err.kind() == ErrorKind::NotFound => return (Vec::new(), None),
        Err(err) => err.to_string(),
    };
    (Vec::new(), Some(format!("{}: {why}", path.display())))
}

/// the old microspace store's entries, as they are, by the stamp of the agent each belongs to;
/// none when there is no store; an error when it can't be read
pub fn read_old(config: &Path) -> Result<Option<BTreeMap<String, Vec<Value>>>, String> {
    let path = config.join(OLD_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let json: Value =
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
    let entries = json["prompts"].as_array().cloned().unwrap_or_default();
    let mut by_stamp: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for entry in entries {
        let stamp = entry["stamp"].as_str().unwrap_or("").to_owned();
        by_stamp.entry(stamp).or_default().push(entry);
    }
    Ok(Some(by_stamp))
}

/// a reminder as a `scheduled-prompts` entry, under its agent's stamp, name and address;
/// `queued` when it has fired and its turn has not started; `running` while its call's run goes
pub fn listing(
    reminder: &Reminder,
    stamp: &str,
    name: &str,
    address: Option<&str>,
    (queued, running): (bool, bool),
) -> ScheduledPrompt {
    ScheduledPrompt {
        id: reminder.id.clone(),
        stamp: stamp.into(),
        name: name.into(),
        address: address.map(str::to_owned),
        prompt: reminder.prompt.clone(),
        label: reminder.label.clone(),
        schedule: reminder.schedule.clone(),
        created: reminder.created.clone(),
        next_due: reminder.next_due.clone(),
        last_ran: reminder.last_ran.clone(),
        queued,
        call: reminder.call.clone(),
        timeout: reminder.timeout,
        last_exit: reminder.last_exit,
        running,
        enabled: reminder.enabled,
    }
}

/// a schedule in a few words: `at 2026-11-27T18:00:00+11:00`, `every 2h`, `daily 18:00`
pub fn schedule_words(schedule: &Schedule) -> String {
    match (&schedule.at, &schedule.every, &schedule.calendar) {
        (Some(at), _, _) => format!("at {at}"),
        (_, Some(every), _) => format!("every {every}"),
        (_, _, Some(rule)) => rule.clone(),
        _ => String::new(),
    }
}

/// what a reminder's run says to the agent (from its listing entry), which MICA shows as
/// `[harness: ...]`; a call reminder with no prompt (one whose run needs a session) names its call
pub fn run_text(reminder: &ScheduledPrompt) -> String {
    let what = match &reminder.call {
        Some(call) if reminder.prompt.is_empty() => format!("its call, {}", call.describe()),
        _ => reminder.prompt.clone(),
    };
    format!(
        "reminder \"{}\" ({}): {what}",
        reminder.label,
        schedule_words(&reminder.schedule),
    )
}

#[cfg(test)]
mod tests;
