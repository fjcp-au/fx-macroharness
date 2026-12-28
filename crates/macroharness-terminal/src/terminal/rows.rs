//! The kind of each row of a shell's emulator, for the catch-up redraw.
//!
//! `vt100` drops the kind mark (OSC 7717), so this follows the marks as the
//! emulator sees them and keeps a kind per row of the scrollback and the
//! screen. A row's kind is the strongest written to it: command over stderr
//! over stdout over prompt. A row also has a `sent` flag (the `sent` mark,
//! written just before the row's end), and a command row a `filtered` flag
//! (`filter=1` on its command mark); both go with the row.
//!
//! - **Marks come at kind changes**, not per line: rows written after a
//!   mark have its kind until the next mark
//! - **Scrolling:** rows move into the scrollback with the screen's scroll,
//!   and the scrollback's oldest drop off at its cap (`on_scroll`)
//! - **Blank rows** (a clear) lose their kind
//! - **Not followed:** scroll regions that don't take the whole screen,
//!   and inserted or deleted lines; a row there keeps what it had

use std::collections::VecDeque;

use microprotocol::shell::Kind;

/// how strongly a kind holds a row
fn rank(kind: Kind) -> u8 {
    match kind {
        Kind::Prompt => 0,
        Kind::Stdout => 1,
        Kind::Stderr => 2,
        Kind::Command { .. } => 3,
    }
}

/// what is kept of one row
#[derive(Debug, Default, Clone, Copy)]
pub struct Row {
    pub kind: Option<Kind>,
    /// its line matched its command's filter (the sent mark)
    pub sent: bool,
    /// a command row whose mark said `filter=1`
    pub filtered: bool,
}

#[derive(Debug, Default)]
pub struct Rows {
    /// the scrollback's rows, oldest first, then the screen's
    lines: VecDeque<Row>,
    /// the screen's height
    height: u16,
    /// the kind of what is written now
    current: Option<Kind>,
    /// the command being written is filtered (its mark had `filter=1`)
    filtered: bool,
    /// the screen row where the output not yet given its kind starts
    start: u16,
    /// the scrollback's length at the last sync
    seen: usize,
    /// rows that fell off the scrollback's top since the last sync
    dropped: usize,
    /// the alternate screen is up (or was at the last sync)
    alt: bool,
    /// some mark has come
    any: bool,
}

impl Rows {
    pub fn new(height: u16) -> Self {
        Self {
            lines: VecDeque::from(vec![Row::default(); usize::from(height)]),
            height,
            ..Self::default()
        }
    }

    /// a mark has come: a kind has been seen, so a redraw carries marks
    pub fn any(&self) -> bool {
        self.any
    }

    /// the scrollback's rows then the screen's, if they fit the emulator's
    pub fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.lines.iter().copied()
    }

    /// a row fell off the scrollback's top
    pub fn dropped(&mut self, alternate: bool) {
        if !alternate {
            self.dropped += 1;
        }
    }

    fn tag(&mut self, lo: usize, hi: usize, kind: Kind) {
        let filtered = self.filtered && matches!(kind, Kind::Command { .. });
        for line in self.lines.iter_mut().take(hi + 1).skip(lo) {
            if line.kind.is_none_or(|old| rank(kind) > rank(old)) {
                line.kind = Some(kind);
                line.filtered = filtered;
                self.any = true;
            }
        }
    }

    fn fit(&mut self, total: usize) {
        while self.lines.len() > total {
            self.lines.pop_front();
        }
        while self.lines.len() < total {
            self.lines.push_back(Row::default());
        }
    }

    /// bring the rows up to what the emulator has now: what was written
    /// since the last sync gets the current kind
    pub fn sync(&mut self, screen: &vt100::Screen) {
        let (row, col) = screen.cursor_position();
        if screen.alternate_screen() {
            self.alt = true;
            self.dropped = 0;
            return;
        }
        let len = screen.scrollback_len();
        if self.alt {
            self.alt = false;
            self.seen = len;
            self.dropped = 0;
            self.start = row;
            return;
        }
        let pushed = len.saturating_sub(self.seen) + self.dropped;
        for _ in 0..pushed {
            self.lines.push_back(Row::default());
        }
        if let Some(kind) = self.current {
            let lo = self.seen + usize::from(self.start);
            let top = self.seen + pushed + usize::from(row);
            // the cursor on a fresh row's start: nothing written there yet
            let fresh = col == 0 && (pushed > 0 || row > self.start);
            if fresh {
                if top > 0 && lo < top {
                    self.tag(lo, top - 1, kind);
                }
            } else if lo <= top {
                self.tag(lo, top, kind);
            }
        }
        for _ in 0..self.dropped {
            self.lines.pop_front();
        }
        self.fit(len + usize::from(self.height));
        self.seen = len;
        self.dropped = 0;
        self.start = row;
        self.clear_blank(screen, row);
    }

    /// blank screen rows other than `keep` have no kind
    fn clear_blank(&mut self, screen: &vt100::Screen, keep: u16) {
        if !self.any {
            return;
        }
        let cols = screen.size().1.get();
        for (i, text) in screen.rows(0, cols).enumerate() {
            if i != usize::from(keep) && text.trim().is_empty() {
                if let Some(line) = self.lines.get_mut(self.seen + i) {
                    *line = Row::default();
                }
            }
        }
    }

    /// a kind mark has come: what is written next is of this kind
    pub fn mark(&mut self, screen: &vt100::Screen, kind: Kind, filtered: bool) {
        if screen.alternate_screen() {
            return;
        }
        self.sync(screen);
        self.current = Some(kind);
        self.filtered = filtered;
        let (row, _) = screen.cursor_position();
        let index = self.seen + usize::from(row);
        let cols = screen.size().1.get();
        let blank = screen
            .rows(0, cols)
            .nth(usize::from(row))
            .is_none_or(|text| text.trim().is_empty());
        if blank {
            if let Some(line) = self.lines.get_mut(index) {
                *line = Row::default();
            }
        }
        self.tag(index, index, kind);
        if matches!(kind, Kind::Command { .. }) {
            if let Some(line) = self.lines.get_mut(index) {
                line.filtered = filtered;
            }
        }
        self.start = row;
    }

    /// the sent mark has come, just before a line's end: the row the cursor
    /// is on is one the model gets
    pub fn sent(&mut self, screen: &vt100::Screen) {
        if screen.alternate_screen() {
            return;
        }
        self.sync(screen);
        let index = self.seen + usize::from(screen.cursor_position().0);
        if let Some(line) = self.lines.get_mut(index) {
            line.sent = true;
            self.any = true;
        }
    }

    /// the emulator was resized (`before` it, call `sync`): fit the rows to
    /// its new scrollback and screen
    pub fn resized(&mut self, screen: &vt100::Screen, height: u16) {
        self.height = height;
        let len = screen.scrollback_len();
        self.fit(len + usize::from(height));
        self.seen = len;
        self.dropped = 0;
        self.start = screen.cursor_position().0;
    }
}
