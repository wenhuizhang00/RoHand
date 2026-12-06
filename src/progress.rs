//! Opt-in progress communication; reminders ride existing model requests, never start their own.

use std::time::{Duration, Instant};

pub const PROMPT: &str = "
## Progress updates
Before your first tool call, state in one sentence what you are about to do. While working, give short updates at
key moments: when you find something, change direction, or hit a blocker. Brief is good; silent is not. One sentence
per update is almost always enough. Use the person's language.
Share useful findings, decisions and next steps, not your internal deliberation. Group related operations into one
update rather than narrating each tool call. Do not invent progress or repeat an update when nothing has changed.
Before a lengthy operation, briefly say what you are doing and why. If work remains, include your update with the
next tool call in the same response: a reply without a tool call ends your turn. Finish with the result, not a promise
to keep working.
";

pub const REMINDER: &str = "[harness] The user hasn't heard from you in a while. As you continue, keep them updated \
when there's something to tell: a finding, a change of plan, or a blocker. One short sentence is enough; don't narrate \
internal deliberation or invent progress. If work remains, include the update with your next tool call in the same \
response.";

const SILENT_RESPONSES: u32 = 5;
const SILENT_FOR: Duration = Duration::from_secs(60);
const MAX_REMINDERS: u32 = 3;

/// One user turn's silence budget. Tool output and reasoning are not progress reports the person sees.
pub struct Reminder {
    since: Instant,
    silent: u32,
    pub sent: u32,
}

impl Default for Reminder {
    fn default() -> Self {
        Reminder { since: Instant::now(), silent: 0, sent: 0 }
    }
}

impl Reminder {
    pub fn observe(&mut self, reply: &str) {
        if reply.trim().is_empty() {
            self.silent += 1;
        } else {
            self.since = Instant::now();
            self.silent = 0;
            self.sent = 0;
        }
    }

    pub fn note(&mut self) -> Option<&'static str> {
        self.note_at(Instant::now())
    }

    fn note_at(&mut self, now: Instant) -> Option<&'static str> {
        if self.silent == 0 || self.sent >= MAX_REMINDERS {
            return None;
        }
        if self.silent < SILENT_RESPONSES && now.duration_since(self.since) < SILENT_FOR {
            return None;
        }
        self.sent += 1;
        // Re-arm from this reminder, not from the original update, so time-based reminders cannot pile up.
        self.silent = 0;
        self.since = now;
        Some(REMINDER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_wait_for_silence_rearm_and_stop_after_three() {
        let mut r = Reminder::default();
        assert!(r.note().is_none(), "no silence yet");
        for _ in 0..4 {
            r.observe("");
        }
        assert!(r.note().is_none(), "four silent responses within a minute are fine");
        r.observe("");
        assert_eq!(r.note(), Some(REMINDER));
        assert!(r.note().is_none(), "re-armed after a reminder");
        let later = Instant::now() + Duration::from_secs(61);
        r.observe("");
        assert_eq!(r.note_at(later), Some(REMINDER), "a minute of silence counts too");
        r.observe("");
        assert_eq!(r.note_at(later + Duration::from_secs(61)), Some(REMINDER));
        r.observe("");
        assert!(r.note_at(later + Duration::from_secs(200)).is_none(), "at most three reminders");
        r.observe("Found the bug in Spawner.luau.");
        assert_eq!(r.sent, 0, "an update resets the budget");
    }
}
