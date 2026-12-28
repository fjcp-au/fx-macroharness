//! Terminal sessions: a login shell on a PTY (`pty`), with a headless
//! emulator (`vt100`) beside it, so a watcher that attaches late sees what
//! the others see.
//!
//! - **Bytes, as base64:** the shell's output goes to every watcher as
//!   `output` events; any watcher's keystrokes come up as `input`
//! - **Scrollback:** the emulator keeps the screen and up to `SCROLLBACK`
//!   rows above it, for as long as the session lasts; a late watcher gets
//!   them as one `output` that redraws them, then live output
//! - **Size:** one watcher controls it, at first the starter; only its
//!   `resize` sizes the PTY; `take-control` makes any watcher the controller;
//!   every change is told to every watcher as a `size` event, each saying
//!   whether it is the one in control. When the controller leaves, the size
//!   stays as it is and control goes at once to the most recently active
//!   watcher still attached, if any. With no one in control, the first
//!   watcher to attach or to `resize` gets it
//! - **Paused:** a label any client sets or clears (`label`), for every
//!   watcher in the summary; nothing reaches the shell. It clears itself
//!   when the shell works again, as macroscope's did: a watcher's typing, a
//!   command starting (OSC 133;B, from macroscope's ZDOTDIR shim's
//!   `preexec`), or output while a command runs (from its 133;B until the
//!   next prompt's OSC 7)

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use microprotocol::shell::{
    command_mark_bytes, mark_bytes, parse_filtered, parse_mark, parse_sent, Kind, MARK_OSC,
    SENT_MARK,
};

use macroharness_process::{Launch, TermSize};
use macroharness_wire::kind::{
    start_dir, Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime,
};

mod rows;
use rows::{Row, Rows};

/// the kind's name on the wire
pub const KIND: &str = "terminal";
/// the rows the emulator keeps above the screen
pub const SCROLLBACK: usize = 500;
/// a terminal's size when its start doesn't give one
pub const DEFAULT_SIZE: TermSize = TermSize { rows: 24, cols: 80 };
/// the most rows, and the most columns, a terminal may have
pub const MAX_DIMENSION: u16 = 1000;

/// a terminal session's start options (`start`'s `payload`)
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StartOptions {
    /// where the shell starts: a directory inside the location, relative to it
    cwd: Option<String>,
    /// its first size; the starter's resizes take it from there
    rows: Option<u64>,
    cols: Option<u64>,
    /// variables set for the shell, over the harness's own (and over
    /// `TERM` and `COLORTERM`)
    env: BTreeMap<String, String>,
}

/// how to run a terminal at `dir`: `shell -l` on a PTY, in `dir` or the
/// payload's `cwd` inside it, and the emulator that watches it
pub fn launch(dir: &Path, payload: &Value, shell: &str) -> Result<(Launch, Terminal), String> {
    let options: StartOptions = match payload {
        Value::Null => StartOptions::default(),
        other => serde_json::from_value(other.clone())
            .map_err(|err| format!("bad terminal start payload: {err}"))?,
    };
    let size = checked(
        options.rows.unwrap_or(DEFAULT_SIZE.rows.into()),
        options.cols.unwrap_or(DEFAULT_SIZE.cols.into()),
    )?;
    let dir = match options.cwd {
        Some(cwd) => start_dir(dir, &cwd, "location")?,
        None => PathBuf::from(dir),
    };
    for (key, value) in &options.env {
        check_variable(key, value)?;
    }
    let mut env: Vec<(String, String)> = vec![
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
    ];
    env.extend(options.env);
    let launch = Launch {
        program: shell.into(),
        args: vec!["-l".into()],
        dir,
        env,
        pty: Some(size),
    };
    Ok((launch, Terminal::new(size)))
}

/// an `env` entry, if a process can be given it: a name that is not empty,
/// with no `=` or NUL, and a value with no NUL
fn check_variable(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.contains(['=', '\0']) {
        return Err(format!(
            "an `env` name is not empty and has no `=` or NUL, not {key:?}"
        ));
    }
    if value.contains('\0') {
        return Err(format!("the `env` value of {key} has a NUL"));
    }
    Ok(())
}

/// a size, if it is one a terminal can have
fn checked(rows: u64, cols: u64) -> Result<TermSize, String> {
    let dimension = |n: u64| {
        u16::try_from(n)
            .ok()
            .filter(|n| (1..=MAX_DIMENSION).contains(n))
    };
    match (dimension(rows), dimension(cols)) {
        (Some(rows), Some(cols)) => Ok(TermSize { rows, cols }),
        _ => Err(format!(
            "a terminal has 1 to {MAX_DIMENSION} rows and columns, not {rows}x{cols}"
        )),
    }
}

/// what the shell tells the terminal beyond the screen, as macroscope's
/// ZDOTDIR shim has zsh report it: its working directory, by OSC 7 (`ESC ]
/// 7 ; file://HOST/PATH`) at every prompt, and a command starting, by OSC
/// 133;B
#[derive(Debug, Default)]
pub struct Reported {
    /// the absolute path, percent-decoded
    cwd: Option<String>,
    /// a command is running: a 133;B since the last prompt's OSC 7
    running: bool,
    /// a command started since the flag was last taken
    started: bool,
    /// the kind of each row, from the shells' kind marks (OSC 7717)
    rows: Rows,
}

impl vt100::Callbacks for Reported {
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
        self.rows.dropped(alternate_screen);
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        match params {
            [b"7", url @ ..] => {
                // OSC 7 comes at every prompt: no command runs now
                self.running = false;
                // a `;` in the path split it: put it back
                if let Some(path) = file_url_path(&url.join(&b';')) {
                    self.cwd = Some(path);
                }
            }
            [b"133", b"B", ..] => {
                self.running = true;
                self.started = true;
            }
            [code, rest @ ..] if *code == MARK_OSC.as_bytes() => {
                if parse_sent(rest) {
                    self.rows.sent(screen);
                } else if let Some(kind) = parse_mark(rest) {
                    self.rows.mark(screen, kind, parse_filtered(rest));
                }
            }
            _ => {}
        }
    }
}

/// the path of a `file://HOST/PATH` URL, percent-decoded
fn file_url_path(url: &[u8]) -> Option<String> {
    let rest = url.strip_prefix(b"file://")?;
    let path = &rest[rest.iter().position(|&b| b == b'/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut i = 0;
    while i < path.len() {
        let hex = |at: usize| path.get(at).and_then(|&b| (b as char).to_digit(16));
        match (path[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push(u8::try_from(high * 16 + low).ok()?);
                i += 3;
            }
            (byte, _, _) => {
                bytes.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

/// a terminal session's runtime: the emulator, and who controls the size
pub struct Terminal {
    emulator: vt100::Parser<Reported>,
    size: TermSize,
    controller: Option<ClientId>,
    /// the watchers, the most recently active last
    recent: Vec<ClientId>,
    /// control went to another watcher on a detach, not yet told
    handed: bool,
    /// the paused label
    paused: bool,
}

impl Terminal {
    pub fn new(size: TermSize) -> Self {
        let (rows, cols) = nonzero(size);
        Self {
            emulator: vt100::Parser::new_with_callbacks(
                rows,
                cols,
                SCROLLBACK,
                Reported {
                    rows: Rows::new(size.rows.max(1)),
                    ..Reported::default()
                },
            ),
            size,
            controller: None,
            recent: Vec::new(),
            handed: false,
            paused: false,
        }
    }

    /// the watcher in control of the size, if any
    pub fn controller(&self) -> Option<ClientId> {
        self.controller
    }

    /// the watcher in control of the size from now on (none: nobody)
    pub fn set_controller(&mut self, controller: Option<ClientId>) {
        self.controller = controller;
    }

    /// the watchers already attached, the most recently active last
    pub fn set_recent(&mut self, recent: Vec<ClientId>) {
        self.recent = recent;
    }

    fn touch(&mut self, watcher: ClientId) {
        self.recent.retain(|other| *other != watcher);
        self.recent.push(watcher);
    }

    /// the terminal's size
    pub fn size(&self) -> TermSize {
        self.size
    }

    fn resize(&mut self, size: TermSize) {
        let (rows, cols) = nonzero(size);
        {
            let (screen, reported) = self.emulator.screen_and_callbacks_mut();
            reported.rows.sync(screen);
        }
        self.emulator.set_size(rows, cols);
        {
            let (screen, reported) = self.emulator.screen_and_callbacks_mut();
            reported.rows.resized(screen, rows.get());
        }
        self.size = size;
    }

    fn size_event(&self, control: bool) -> Value {
        json!({"type":"size","rows":self.size.rows,"cols":self.size.cols,"control":control})
    }

    /// the size, told to every watcher: the controller that it is in control
    pub fn size_for_everyone(&self) -> Vec<Delivery> {
        match self.controller {
            Some(controller) => vec![
                Delivery {
                    to: Route::Only(controller),
                    payload: self.size_event(true),
                },
                Delivery {
                    to: Route::AllBut(vec![controller]),
                    payload: self.size_event(false),
                },
            ],
            None => vec![Delivery {
                to: Route::All,
                payload: self.size_event(false),
            }],
        }
    }

    /// bytes that make a fresh terminal of this size show what this one
    /// shows: a reset, the scrollback (scrolled up off the screen, so it
    /// lands in the watcher's own scrollback), then the screen, the cursor
    /// and the input modes. On the alternate screen (a full-screen program)
    /// it is that screen alone: the scrollback belongs to the main one
    pub fn redraw(&mut self) -> Vec<u8> {
        let mut out = String::from("\x1bc");
        let rows = usize::from(self.size.rows);
        let cols = self.size.cols;
        let (screen, reported) = self.emulator.screen_and_callbacks_mut();
        reported.rows.sync(screen);
        let kinds: Vec<Row> = reported.rows.rows().collect();
        let marked = reported.rows.any() && !screen.alternate_screen();
        if screen.alternate_screen() {
            out.push_str("\x1b[?1049h");
        } else {
            let mut lines = Vec::new();
            let mut offset = screen.scrollback_len();
            while offset > 0 {
                // the view `offset` rows back starts with the scrollback's oldest unseen rows
                screen.set_scrollback(offset);
                let take = offset.min(rows);
                lines.extend(screen.rows_formatted(0, cols).take(take));
                offset -= take;
            }
            screen.set_scrollback(0);
            if !lines.is_empty() {
                for (i, line) in lines.iter().enumerate() {
                    if let Some(row) = kinds.get(i) {
                        out.push_str(&marks(row));
                    }
                    out.push_str(line);
                    out.push_str("\x1b[m\r\n");
                }
                // the last of them scrolled up off the screen too
                out.push_str(&"\r\n".repeat(rows - 1));
            }
        }
        if marked {
            // each row at its place, after its mark
            let scrolled = lines_len(&kinds, rows);
            for (i, line) in screen.rows_formatted(0, cols).enumerate() {
                out.push_str(&format!("\x1b[{};1H", i + 1));
                if let Some(row) = kinds.get(scrolled + i) {
                    out.push_str(&marks(row));
                }
                out.push_str(&line);
                out.push_str("\x1b[m");
            }
            out.push_str(&screen.input_mode_formatted());
            out.push_str(&screen.cursor_state_formatted());
            out.push_str(&screen.attributes_formatted());
        } else {
            out.push_str(&screen.state_formatted());
        }
        out.into_bytes()
    }
}

/// a row's marks, as text: its kind (a filtered command's with `filter=1`),
/// then the sent mark if its line was sent, so the cursor is on the row
/// each is for
fn marks(row: &Row) -> String {
    let mut bytes = match row.kind {
        Some(Kind::Command { origin }) if row.filtered => command_mark_bytes(origin, true),
        Some(kind) => mark_bytes(kind),
        None => Vec::new(),
    };
    if row.sent {
        bytes.extend_from_slice(SENT_MARK);
    }
    String::from_utf8(bytes).unwrap_or_default()
}

/// how many of the rows belong to the scrollback: those before the screen's rows
fn lines_len(kinds: &[Row], rows: usize) -> usize {
    kinds.len().saturating_sub(rows)
}

fn nonzero(size: TermSize) -> (NonZeroU16, NonZeroU16) {
    let one = NonZeroU16::MIN;
    (
        NonZeroU16::new(size.rows).unwrap_or(one),
        NonZeroU16::new(size.cols).unwrap_or(one),
    )
}

/// a request's size, if it has one: `None` for neither field, an error for
/// half of one or a bad one
fn requested_size(payload: &Value) -> Result<Option<TermSize>, String> {
    let rows = payload.get("rows");
    let cols = payload.get("cols");
    if rows.is_none() && cols.is_none() {
        return Ok(None);
    }
    match (rows.and_then(Value::as_u64), cols.and_then(Value::as_u64)) {
        (Some(rows), Some(cols)) => checked(rows, cols).map(Some),
        _ => Err("a size is `rows` and `cols`, both whole numbers".into()),
    }
}

impl Runtime for Terminal {
    fn output(&mut self, payload: Value) -> Outcome {
        if payload.get("type").and_then(Value::as_str) == Some("output") {
            if let Some(Ok(bytes)) = payload
                .get("data")
                .and_then(Value::as_str)
                .map(|data| STANDARD.decode(data))
            {
                // output while a command runs is work; at a prompt it is a
                // redraw, a resize's repaint, or typing's echo
                let ran = self.emulator.callbacks().running;
                self.emulator.process(&bytes);
                {
                    let (screen, reported) = self.emulator.screen_and_callbacks_mut();
                    reported.rows.sync(screen);
                }
                let started = std::mem::take(&mut self.emulator.callbacks_mut().started);
                if ran || started {
                    self.paused = false;
                }
            }
        }
        Outcome {
            deliveries: vec![Delivery {
                to: Route::All,
                payload,
            }],
            to_instance: vec![],
        }
    }

    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        self.touch(from);
        let kind = payload.get("type").and_then(Value::as_str);
        match kind {
            Some("input") => {
                let data = payload.get("data").and_then(Value::as_str);
                if data.is_none_or(|data| STANDARD.decode(data).is_err()) {
                    return Err("a terminal's `input` carries its bytes as base64 in `data`".into());
                }
                // typing ends a pause
                self.paused = false;
                Ok(Forward {
                    line: Some(json!({"type":"input","data":data}).to_string()),
                    resolved: None,
                    deliveries: vec![],
                })
            }
            Some("resize") => {
                // with no one in control, the first to resize takes it
                self.controller.get_or_insert(from);
                if self.controller != Some(from) {
                    return Err(
                        "only the watcher in control sizes the terminal: send `take-control` first"
                            .into(),
                    );
                }
                let size = requested_size(payload)?.ok_or("a `resize` needs `rows` and `cols`")?;
                self.resize(size);
                Ok(Forward {
                    line: Some(resize_line(size)),
                    resolved: None,
                    deliveries: self.size_for_everyone(),
                })
            }
            Some("take-control") => {
                let size = requested_size(payload)?;
                self.controller = Some(from);
                let line = size.filter(|size| *size != self.size).map(|size| {
                    self.resize(size);
                    resize_line(size)
                });
                Ok(Forward {
                    line,
                    resolved: None,
                    deliveries: self.size_for_everyone(),
                })
            }
            _ => Err("a terminal's input is `input`, `resize` or `take-control`".into()),
        }
    }

    fn attached(&mut self, watcher: ClientId) -> Catchup {
        self.touch(watcher);
        self.controller.get_or_insert(watcher);
        let redraw = STANDARD.encode(self.redraw());
        Catchup {
            to_watcher: vec![
                self.size_event(self.controller == Some(watcher)),
                json!({"type":"output","data":redraw}),
            ],
            to_instance: vec![],
        }
    }

    fn detached(&mut self, watcher: ClientId) -> Vec<String> {
        self.recent.retain(|other| *other != watcher);
        if self.controller == Some(watcher) {
            // the size stays as it is; the most recently active watcher
            // left, if any, controls it
            self.controller = self.recent.last().copied();
            self.handed = self.controller.is_some();
        }
        vec![]
    }

    fn handover(&mut self) -> Vec<Delivery> {
        if std::mem::take(&mut self.handed) {
            self.size_for_everyone()
        } else {
            vec![]
        }
    }

    fn started(&mut self, starter: ClientId) -> Vec<Delivery> {
        self.touch(starter);
        self.controller = Some(starter);
        vec![Delivery {
            to: Route::Only(starter),
            payload: self.size_event(true),
        }]
    }

    /// the size, the controller's client id (`null`: no one), the paused
    /// label, whether a command is running (133;B to OSC 7), and the
    /// shell's `cwd` once it reports one (OSC 7)
    fn summary(&self) -> Option<Value> {
        let mut summary = json!({
            "rows": self.size.rows,
            "cols": self.size.cols,
            "controller": self.controller,
            "paused": self.paused,
            "running": self.emulator.callbacks().running,
        });
        if let Some(cwd) = &self.emulator.callbacks().cwd {
            summary["cwd"] = cwd.as_str().into();
        }
        Some(summary)
    }

    fn label_paused(&mut self, paused: bool) -> bool {
        self.paused = paused;
        true
    }
}

fn resize_line(size: TermSize) -> String {
    json!({"type":"resize","rows":size.rows,"cols":size.cols}).to_string()
}

#[cfg(test)]
mod tests;
