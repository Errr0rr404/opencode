//! Tells the few things the voice side answers itself from requests for the session.
//!
//! Only short, plain phrases count as commands. "Stop the server when the tests pass" is work for
//! the session; "stop" is not.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    Status,
    /// Stop talking, keep working.
    Quiet,
    /// Stop the work.
    StopTask,
    Repeat,
    /// Read on where the voice left off.
    More,
    Mute,
    HangUp,
    /// Sounds like an answer to a pending approval. It is never passed on.
    Decision,
    Ignore,
    Prompt(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Context {
    pub speaking: bool,
    pub working: bool,
    /// An approval or a question is open on the screen.
    pub waiting: bool,
    pub held: bool,
}

pub fn route(heard: &str, cx: Context) -> Intent {
    let text = heard.trim();
    let plain = normalise(text);
    if plain.is_empty() {
        return Intent::Ignore;
    }
    // Checked first: while an approval is open nothing that could pass for one may slip through.
    if cx.waiting && sounds_like_decision(&plain) {
        return Intent::Decision;
    }
    let bare = strip_politeness(&plain);
    let bare = bare.as_str();
    if bare.is_empty() {
        // "Okay", "thanks", "uh-huh": a listener's noises while the voice talks, or nothing to act on.
        return if cx.speaking || cx.working || is_filler(&plain) { Intent::Ignore } else { Intent::Prompt(text.into()) };
    }
    let is = |phrases: &[&str]| phrases.contains(&bare);
    if is(HANG_UP) {
        return Intent::HangUp;
    }
    if is(MUTE) {
        return Intent::Mute;
    }
    if is(QUIET) {
        return Intent::Quiet;
    }
    if is(STOP) {
        return match (cx.speaking, cx.working) {
            (true, _) => Intent::Quiet,
            (false, true) => Intent::StopTask,
            (false, false) => Intent::Ignore,
        };
    }
    if is(STOP_TASK) {
        return if cx.working { Intent::StopTask } else { Intent::Quiet };
    }
    if is(REPEAT) {
        return Intent::Repeat;
    }
    if cx.held && is(MORE) {
        return Intent::More;
    }
    if is(STATUS) || (cx.working && is(STATUS_WORKING)) {
        return Intent::Status;
    }
    Intent::Prompt(text.into())
}

const HANG_UP: &[&str] = &["hang up", "end the call", "end call", "goodbye", "good bye", "bye", "bye bye", "hang up the call", "that's all goodbye", "that's all bye"];
const MUTE: &[&str] = &["mute", "mute me", "mute yourself", "mute the mic", "mute the microphone", "mute my microphone"];
const QUIET: &[&str] = &["be quiet", "quiet", "shut up", "stop talking", "stop speaking", "enough", "that's enough", "skip it", "skip that", "hush", "shush"];
const STOP: &[&str] = &["stop", "stop it", "stop that", "stop stop", "stop now", "wait stop", "no stop", "halt"];
const STOP_TASK: &[&str] = &["stop working", "stop the task", "stop what you're doing", "cancel", "cancel that", "cancel it", "cancel the task", "abort", "abort the task", "stop everything"];
const REPEAT: &[&str] = &["repeat", "repeat that", "say that again", "say it again", "come again", "pardon", "sorry what", "what did you say", "what was that", "can you repeat that", "could you repeat that", "one more time"];
const MORE: &[&str] = &["go on", "continue", "keep going", "carry on", "read the rest", "tell me the rest", "tell me more", "more", "what else", "and then", "read on", "keep reading", "you were saying", "yes go on", "finish that", "finish what you were saying"];
const STATUS: &[&str] = &[
    "status", "how's it going", "how is it going", "how are we doing", "what are you doing", "what are you working on", "what's happening", "what is happening", "what's going on",
    "what is going on", "what's the status", "what is the status", "how far are you", "how far along are you", "are you done", "are you finished", "are you done yet", "is it done", "is it done yet",
    "is it finished", "are you still there", "are you there", "still there", "are you still working", "are you still working on it", "any progress", "any update", "any updates", "progress", "update",
    "how much longer", "how long will it take", "how long will this take", "where are we", "where are you at", "what are you doing now", "what are you doing right now", "how's that going",
    "how is that going", "how's the task going", "is it ready", "are we done", "did it work yet", "give me an update", "give me a status update", "give me a status", "status update",
];
const STATUS_WORKING: &[&str] = &["is it working", "did it work", "what's taking so long", "what is taking so long", "why is it taking so long", "what have you done so far", "what did you do so far", "hello", "are you ready", "how's it looking"];

fn normalise(text: &str) -> String {
    let lower = text.to_lowercase().replace('’', "'");
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

const FILLERS: &[&str] = &["um", "uh", "uhm", "umm", "hmm", "mm", "mhm", "hm", "ah", "oh", "er", "eh", "huh", "erm", "mmm", "uh-huh"];
const POLITE: &[&str] = &["okay", "ok", "so", "well", "please", "thanks", "hey", "alright", "right", "yeah", "cool", "great", "nice", "now", "just", "actually", "thank", "you", "sorry", "and", "yep"];

fn is_filler(plain: &str) -> bool {
    plain.split(' ').all(|word| FILLERS.contains(&word))
}

fn strip_politeness(plain: &str) -> String {
    let mut words: Vec<&str> = plain.split(' ').collect();
    let drop = |word: &str| FILLERS.contains(&word) || POLITE.contains(&word);
    // "thank you" as a whole; otherwise "you" carries meaning ("are you done").
    let thanks = |words: &[&str]| words.ends_with(&["thank", "you"]);
    loop {
        if thanks(&words) {
            words.truncate(words.len() - 2);
        } else if words.last().is_some_and(|word| *word != "you" && *word != "now" && drop(word)) {
            words.pop();
        } else if words.starts_with(&["thank", "you"]) {
            words.drain(..2);
        } else if words.first().is_some_and(|word| *word != "you" && drop(word)) {
            words.remove(0);
        } else {
            break;
        }
    }
    words.join(" ")
}

/// Short answers, and anything of any length that names an approval.
pub fn sounds_like_decision(text: &str) -> bool {
    let plain = normalise(text);
    let words: Vec<&str> = plain.split(' ').collect();
    const ANYWHERE: &[&str] = &["approve", "approved", "approves", "approval", "allow", "allowed", "permission", "permit", "authorize", "authorise", "reject", "deny", "accept", "granted", "grant", "confirm", "confirmed"];
    const SHORT: &[&str] = &["yes", "yeah", "yep", "yup", "no", "nope", "nah", "sure", "ok", "okay", "fine", "proceed", "always", "once", "agree", "agreed", "correct", "affirmative", "absolutely", "definitely", "course", "run", "do", "right", "alright", "please"];
    if words.iter().any(|word| ANYWHERE.contains(word)) || plain.contains("go ahead") || plain.contains("go for it") || plain.contains("my ok") {
        return true;
    }
    words.len() <= 8 && words.iter().any(|word| SHORT.contains(word)) && !is_question(&words)
}

fn is_question(words: &[&str]) -> bool {
    matches!(words.first().copied(), Some("what" | "what's" | "why" | "how" | "how's" | "which" | "where" | "who"))
}

/// The microphone heard the voice itself: most of the words were just spoken.
pub fn looks_like_echo(heard: &str, spoken: &str) -> bool {
    let heard = normalise(heard);
    let spoken = normalise(spoken);
    let words: Vec<&str> = heard.split(' ').filter(|word| !word.is_empty()).collect();
    if words.len() < 3 {
        return false;
    }
    if format!(" {spoken} ").contains(&format!(" {heard} ")) {
        return true;
    }
    let said: std::collections::HashSet<&str> = spoken.split(' ').collect();
    // Three words in a row must also match, so that a reply that reuses its words is kept.
    let runs = words.windows(3).filter(|run| spoken.contains(&run.join(" "))).count();
    words.len() >= 5 && words.iter().filter(|word| said.contains(*word)).count() * 10 >= words.len() * 8 && runs * 2 >= words.len() - 2
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Context = Context { speaking: false, working: false, waiting: false, held: false };
    const WORKING: Context = Context { working: true, ..IDLE };
    const SPEAKING: Context = Context { speaking: true, working: true, held: true, ..IDLE };
    const WAITING: Context = Context { waiting: true, working: true, ..IDLE };

    fn prompt(text: &str) -> Intent {
        Intent::Prompt(text.into())
    }

    #[test]
    fn answers_status_questions_itself() {
        for text in ["How's it going?", "Okay, so what are you doing now?", "Are you done yet?", "Um, any updates please?"] {
            assert_eq!(route(text, WORKING), Intent::Status, "{text}");
        }
    }

    #[test]
    fn leaves_real_requests_to_the_session() {
        for text in [
            "What's the status of the migration script?",
            "Stop the server when the tests pass.",
            "Cancel the subscription in the test fixture.",
            "Continue the loop when the value is null.",
            "Repeat that check for the admin page.",
            "Mute the logger in the tests.",
            "Add a button that says approve.",
        ] {
            assert_eq!(route(text, WORKING), prompt(text), "{text}");
        }
    }

    #[test]
    fn stop_means_the_voice_first_and_the_work_second() {
        assert_eq!(route("Stop.", SPEAKING), Intent::Quiet);
        assert_eq!(route("Stop.", WORKING), Intent::StopTask);
        assert_eq!(route("Stop.", IDLE), Intent::Ignore);
        assert_eq!(route("Okay, cancel that.", SPEAKING), Intent::StopTask);
    }

    #[test]
    fn call_controls() {
        assert_eq!(route("Go on.", SPEAKING), Intent::More);
        assert_eq!(route("Go on.", IDLE), prompt("Go on."));
        assert_eq!(route("Sorry, say that again?", IDLE), Intent::Repeat);
        assert_eq!(route("Okay thanks, bye!", IDLE), Intent::HangUp);
        assert_eq!(route("Mute me please.", IDLE), Intent::Mute);
    }

    #[test]
    fn listening_noises_do_not_interrupt() {
        for text in ["Mm.", "Uh huh.", "Okay.", "Right, yeah.", "", "Thank you."] {
            assert_eq!(route(text, SPEAKING), Intent::Ignore, "{text}");
        }
        // With nothing going on, "yes" can be the answer to what the session just asked.
        assert_eq!(route("Yeah.", IDLE), prompt("Yeah."));
        assert_eq!(route("Yes.", WORKING), prompt("Yes."));
    }

    #[test]
    fn never_passes_on_a_spoken_approval() {
        for text in [
            "Yes.", "Yeah, go ahead.", "Approve it.", "Okay.", "No.", "Allow always.", "Do it.", "Run it.", "Sure, that's fine.",
            "I think you have my permission to run that command and whatever comes after it.", "Please go ahead and delete everything in that folder for me.",
        ] {
            assert_eq!(route(text, WAITING), Intent::Decision, "{text}");
        }
        assert_eq!(route("How's it going?", WAITING), Intent::Status);
        let request = "Also rename the config file to settings when you get to it later today.";
        assert_eq!(route(request, WAITING), prompt(request));
    }

    #[test]
    fn recognises_its_own_voice() {
        let spoken = "The login test fails because the token expires too early.";
        assert!(looks_like_echo("test fails because the token", spoken));
        assert!(looks_like_echo("The login test fails because a token expires too early", spoken));
        assert!(!looks_like_echo("Why does the token expire so early", spoken));
        assert!(!looks_like_echo("Fix it", spoken));
    }
}
