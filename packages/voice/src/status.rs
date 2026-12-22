//! What the session is doing, kept from its event stream so the voice can answer at once.

use std::collections::HashMap;

use crate::speech::inline_text;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Command,
    Edit,
    Other,
    Question,
}

impl Decision {
    pub fn from_action(action: &str) -> Self {
        match action {
            "shell" | "bash" | "execute" => Self::Command,
            "edit" | "write" | "patch" => Self::Edit,
            _ => Self::Other,
        }
    }

    pub fn ask(&self) -> &'static str {
        match self {
            Self::Command => "I need your OK to run a command.",
            Self::Edit => "I need your OK to change a file.",
            Self::Other => "I need your OK for the next step.",
            Self::Question => "I have a question for you.",
        }
    }
}

/// What the server says about the session on the call.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    Connected { working: bool },
    Disconnected,
    Started,
    Succeeded,
    Failed,
    Interrupted { by_user: bool },
    TextStarted,
    TextDelta(String),
    TextEnded(String),
    ToolNamed { id: String, name: String },
    ToolCalled { id: String, input: serde_json::Value },
    ToolEnded { id: String, ok: bool },
    DecisionAsked { id: String, decision: Decision },
    DecisionDone { id: String, refused: bool },
}

#[derive(Debug, Default)]
pub struct Tracker {
    working_since: Option<u64>,
    ended: Option<(u64, &'static str)>,
    names: HashMap<String, String>,
    running: Vec<(String, String)>,
    last_activity: String,
    edited: Vec<String>,
    failed_tools: usize,
    pending: Vec<(String, Decision)>,
    reported: String,
}

impl Tracker {
    pub fn working(&self) -> bool {
        self.working_since.is_some()
    }

    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn asked(&self, id: &str) -> bool {
        self.pending.iter().any(|(pending, _)| pending == id)
    }

    pub fn pending(&self) -> Option<&Decision> {
        self.pending.first().map(|(_, decision)| decision)
    }

    pub fn worked_ms(&self, now: u64) -> u64 {
        self.working_since.map_or(0, |since| now.saturating_sub(since))
    }

    pub fn apply(&mut self, event: &ServerEvent, now: u64) {
        match event {
            ServerEvent::Connected { working } => {
                self.pending.clear();
                match (working, self.working()) {
                    (true, false) => self.begin(now),
                    (false, true) => self.end(now, "finished"),
                    _ => {}
                }
            }
            ServerEvent::Started => {
                if !self.working() {
                    self.begin(now);
                }
            }
            ServerEvent::Succeeded => self.end(now, "finished"),
            ServerEvent::Failed => self.end(now, "ran into an error"),
            ServerEvent::Interrupted { .. } => self.end(now, "was stopped"),
            ServerEvent::ToolNamed { id, name } => {
                self.names.insert(id.clone(), name.clone());
            }
            ServerEvent::ToolCalled { id, input } => {
                let name = self.names.get(id).cloned().unwrap_or_default();
                let doing = describe(&name, input);
                if matches!(name.as_str(), "edit" | "write" | "patch")
                    && let Some(file) = file(input)
                    && !self.edited.contains(&file)
                {
                    self.edited.push(file);
                }
                self.last_activity = doing.clone();
                self.running.push((id.clone(), doing));
            }
            ServerEvent::ToolEnded { id, ok } => {
                self.names.remove(id);
                self.running.retain(|(running, _)| running != id);
                self.failed_tools += usize::from(!ok);
            }
            ServerEvent::DecisionAsked { id, decision } => {
                if !self.pending.iter().any(|(pending, _)| pending == id) {
                    self.pending.push((id.clone(), decision.clone()));
                }
            }
            ServerEvent::DecisionDone { id, .. } => self.pending.retain(|(pending, _)| pending != id),
            ServerEvent::Disconnected | ServerEvent::TextStarted | ServerEvent::TextDelta(_) | ServerEvent::TextEnded(_) => {}
        }
    }

    fn begin(&mut self, now: u64) {
        *self = Self { working_since: Some(now), pending: std::mem::take(&mut self.pending), ..Self::default() };
    }

    fn end(&mut self, now: u64, how: &'static str) {
        self.working_since = None;
        self.ended = Some((now, how));
        self.running.clear();
        self.names.clear();
        self.pending.clear();
    }

    /// The answer to "how is it going?".
    pub fn answer(&self, now: u64) -> String {
        if let Some(decision) = self.pending() {
            return format!("I'm waiting for you. {} It's on your screen.", decision.ask());
        }
        let Some(since) = self.working_since else {
            return match self.ended {
                Some((at, how)) if now.saturating_sub(at) < 5_000 => format!("I'm not working on anything now. The last task just {how}."),
                Some((at, how)) => format!("I'm not working on anything now. The last task {how} {} ago.", duration(now - at)),
                None => "I'm not working on anything right now. What would you like to do?".into(),
            };
        };
        let mut text = match now.saturating_sub(since) {
            0..10_000 => "I've just started.".to_string(),
            ms => format!("I'm still on it, {} in.", duration(ms)),
        };
        if let Some(doing) = self.doing() {
            text.push_str(&format!(" Right now I'm {doing}."));
        }
        match self.edited.as_slice() {
            [] => {}
            [one] => text.push_str(&format!(" So far I've changed {one}.")),
            many => text.push_str(&format!(" So far I've changed {} files.", crate::speech::number(many.len() as u64))),
        }
        text
    }

    /// A short remark for a long silence, or nothing when it would only repeat the last one.
    pub fn progress(&mut self) -> Option<String> {
        let doing = self.doing()?.to_string();
        if doing == self.reported {
            return None;
        }
        self.reported.clone_from(&doing);
        Some(format!("Still going. I'm {doing}."))
    }

    fn doing(&self) -> Option<&str> {
        self.running.last().map(|(_, doing)| doing.as_str()).or(Some(self.last_activity.as_str())).filter(|doing| !doing.is_empty())
    }
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1_000;
    let say = |n: u64, unit: &str| format!("{} {unit}{}", crate::speech::number(n), if n == 1 { "" } else { "s" });
    match seconds {
        0..55 => say((seconds / 10 * 10).max(10), "second"),
        55..3_300 => format!("about {}", say(((seconds + 30) / 60).max(1), "minute")),
        _ => format!("about {}", say(((seconds + 1_800) / 3_600).max(1), "hour")),
    }
}

fn file(input: &serde_json::Value) -> Option<String> {
    let path = ["filePath", "path", "file_path", "file"].iter().find_map(|key| input.get(key)?.as_str())?;
    Some(inline_text(path).trim_end_matches('.').to_string()).filter(|name| !name.is_empty())
}

fn describe(name: &str, input: &serde_json::Value) -> String {
    let with_file = |verb: &str, bare: &str| file(input).map_or(bare.to_string(), |file| format!("{verb} {file}"));
    match name {
        "shell" | "bash" => command(input.get("command").and_then(|c| c.as_str()).unwrap_or("")).into(),
        "read" => with_file("reading", "reading the code"),
        "edit" | "write" | "patch" => with_file("editing", "editing files"),
        "grep" | "glob" => "searching the code".into(),
        "webfetch" | "websearch" => "looking something up on the web".into(),
        "subagent" | "task" => "waiting for a helper to finish its part".into(),
        "todo" => "planning the steps".into(),
        "question" => "asking you a question".into(),
        _ => "working through the steps".into(),
    }
}

/// Names the kind of command. The command itself is on the screen and is never read out.
fn command(line: &str) -> &'static str {
    let line = line.to_ascii_lowercase();
    let has = |words: &[&str]| line.split(|c: char| !(c.is_alphanumeric())).any(|word| words.contains(&word));
    if has(&["rm", "mv", "cp", "unlink"]) {
        "moving or deleting files"
    } else if has(&["test", "tests", "pytest", "jest", "vitest", "rspec", "nextest"]) {
        "running the tests"
    } else if has(&["install", "add"]) && has(&["npm", "pnpm", "yarn", "bun", "pip", "brew", "apt", "cargo", "uv", "gem"]) {
        "installing packages"
    } else if has(&["lint", "eslint", "clippy", "ruff", "typecheck", "tsc", "check"]) {
        "checking the code"
    } else if has(&["build", "make", "compile", "webpack", "vite", "gradle", "xcodebuild"]) {
        "running the build"
    } else if has(&["git", "gh"]) {
        "looking at the repository"
    } else if has(&["rg", "grep", "find", "ls", "cat", "sed", "head", "tail"]) {
        "looking through the files"
    } else {
        "running a command"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(tracker: &mut Tracker, id: &str, name: &str, input: serde_json::Value, now: u64) {
        tracker.apply(&ServerEvent::ToolNamed { id: id.into(), name: name.into() }, now);
        tracker.apply(&ServerEvent::ToolCalled { id: id.into(), input }, now);
    }

    #[test]
    fn tells_what_it_is_doing_and_what_changed() {
        let mut t = Tracker::default();
        t.apply(&ServerEvent::Started, 1_000);
        assert_eq!(t.answer(2_000), "I've just started.");
        call(&mut t, "a", "edit", json!({"filePath": "/repo/src/login.rs"}), 3_000);
        t.apply(&ServerEvent::ToolEnded { id: "a".into(), ok: true }, 4_000);
        call(&mut t, "b", "shell", json!({"command": "cargo test --locked"}), 5_000);
        assert_eq!(t.answer(125_000), "I'm still on it, about two minutes in. Right now I'm running the tests. So far I've changed login dot R S.");
        t.apply(&ServerEvent::Succeeded, 130_000);
        assert_eq!(t.answer(131_000), "I'm not working on anything now. The last task just finished.");
        assert_eq!(t.answer(330_000), "I'm not working on anything now. The last task finished about three minutes ago.");
    }

    #[test]
    fn a_pending_approval_comes_first() {
        let mut t = Tracker::default();
        t.apply(&ServerEvent::Started, 0);
        t.apply(&ServerEvent::DecisionAsked { id: "p".into(), decision: Decision::from_action("shell") }, 10);
        assert_eq!(t.answer(20), "I'm waiting for you. I need your OK to run a command. It's on your screen.");
        t.apply(&ServerEvent::DecisionDone { id: "p".into(), refused: false }, 30);
        assert!(!t.waiting());
    }

    #[test]
    fn progress_is_said_once_per_activity() {
        let mut t = Tracker::default();
        t.apply(&ServerEvent::Started, 0);
        assert_eq!(t.progress(), None);
        call(&mut t, "a", "grep", json!({}), 1);
        assert_eq!(t.progress().as_deref(), Some("Still going. I'm searching the code."));
        assert_eq!(t.progress(), None);
    }

    #[test]
    fn commands_are_named_not_read() {
        assert_eq!(command("cd web && npm run test -- --token=abc"), "running the tests");
        assert_eq!(command("pnpm add zod"), "installing packages");
        assert_eq!(command("rm -rf build-cache"), "moving or deleting files");
        assert_eq!(command("curl -H 'x: y' localhost"), "running a command");
    }
}
