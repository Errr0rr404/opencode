//! Turns the session's markdown into sentences worth saying, while it is still being written.
//!
//! Prose is spoken as soon as a natural boundary arrives. Code, tables and logs are only described:
//! the full text stays on the screen.

mod inline;

pub use inline::{clean, number};

/// A name or path as it is said inside a sentence.
pub fn inline_text(text: &str) -> String {
    clean(text).trim_end_matches('.').to_string()
}

/// Spoken words in one reply before the rest is left on the screen (about 40 seconds).
pub const WORD_BUDGET: usize = 110;
/// A remainder this short is read out rather than announced.
const SMALL_REST: usize = 25;
const LIST_ITEMS: usize = 3;
const BLOCKS_MENTIONED: usize = 2;

pub const REST_NOTICE: &str = "The rest is on your screen. Say go on if you want to hear it.";

#[derive(Debug, PartialEq)]
enum Block {
    Prose,
    Code { fence: String, lang: String, lines: usize },
    Table { rows: usize },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Line {
    /// Not enough characters yet to tell what this line is.
    Undecided,
    /// Being read as prose, so its text already moved to `prose`.
    Prose,
    /// Needs its newline before it means anything (headings, fences, table rows, skipped items).
    Whole,
}

pub struct Chunker {
    block: Block,
    line: String,
    kind: Line,
    prose: String,
    started: bool,
    words: usize,
    budget: usize,
    over: bool,
    held: Vec<String>,
    items: usize,
    skipped_items: usize,
    raw_lines: usize,
    blocks: usize,
    out: Vec<String>,
}

impl Default for Chunker {
    fn default() -> Self {
        Self::new(WORD_BUDGET)
    }
}

impl Chunker {
    pub fn new(budget: usize) -> Self {
        Self {
            block: Block::Prose,
            line: String::new(),
            kind: Line::Undecided,
            prose: String::new(),
            started: false,
            words: 0,
            budget,
            over: false,
            held: Vec::new(),
            items: 0,
            skipped_items: 0,
            raw_lines: 0,
            blocks: 0,
            out: Vec::new(),
        }
    }

    /// Adds streamed text and returns the chunks that are ready to say.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        for ch in delta.chars() {
            match ch {
                '\r' => {}
                '\n' => self.end_line(),
                _ => self.add(ch),
            }
        }
        std::mem::take(&mut self.out)
    }

    /// The reply is complete: says what is left, or that the rest is on the screen.
    pub fn finish(&mut self) -> Vec<String> {
        if !self.line.is_empty() || self.kind == Line::Prose {
            self.end_line();
        }
        self.close_block();
        self.flush_prose();
        self.end_list();
        self.end_raw();
        if self.over {
            let rest: usize = self.held.iter().map(|text| count(text)).sum();
            if rest <= SMALL_REST {
                let held = std::mem::take(&mut self.held);
                self.out.extend(held);
            } else {
                self.out.push(REST_NOTICE.into());
            }
        }
        std::mem::take(&mut self.out)
    }

    /// What was left on the screen, for "go on".
    pub fn take_held(&mut self) -> Vec<String> {
        std::mem::take(&mut self.held)
    }

    fn add(&mut self, ch: char) {
        if self.kind == Line::Prose {
            self.prose.push(ch);
            self.split_prose();
            return;
        }
        self.line.push(ch);
        if self.kind == Line::Undecided {
            self.classify(false);
        }
    }

    fn classify(&mut self, complete: bool) {
        if self.block != Block::Prose {
            self.kind = Line::Whole;
            return;
        }
        let line = self.line.clone();
        let text = line.trim_start();
        if text.is_empty() {
            return;
        }
        let first = text.chars().next().unwrap_or(' ');
        if matches!(first, '#' | '|') {
            self.kind = Line::Whole;
            return;
        }
        if matches!(first, '`' | '~') && !complete && text.len() < 3 && text.chars().all(|c| c == first) {
            return;
        }
        if text.starts_with("```") || text.starts_with("~~~") {
            self.kind = Line::Whole;
            return;
        }
        // "2026-12-21 10:03" opens a log line; wait until the date can be told from a number.
        let stamp_so_far = text.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | '/' | '['));
        if stamp_so_far && text.contains(|c: char| c.is_ascii_digit()) && text.len() < 10 && !complete {
            return;
        }
        if is_stamped(text) {
            self.kind = Line::Whole;
            return;
        }
        match marker(text) {
            Marker::Maybe if !complete => {}
            Marker::Rule => self.kind = Line::Whole,
            Marker::Item(rest) => {
                let rest = rest.to_string();
                self.flush_prose();
                self.end_raw();
                self.items += 1;
                if self.items > LIST_ITEMS {
                    self.skipped_items += 1;
                    self.kind = Line::Whole;
                } else {
                    self.begin_prose(&rest);
                }
            }
            _ => {
                // An indented line under a list item continues that item.
                if self.items > 0 && !self.line.starts_with(' ') {
                    self.flush_prose();
                    self.end_list();
                } else if self.skipped_items > 0 {
                    self.kind = Line::Whole;
                    return;
                }
                let rest = text.trim_start_matches(['>', ' ']).to_string();
                self.begin_prose(&rest);
            }
        }
    }

    fn begin_prose(&mut self, text: &str) {
        self.kind = Line::Prose;
        self.line.clear();
        if !self.prose.is_empty() && !self.prose.ends_with(' ') {
            self.prose.push(' ');
        }
        self.prose.push_str(text);
    }

    fn end_line(&mut self) {
        if self.kind == Line::Undecided {
            self.classify(true);
        }
        let line = std::mem::take(&mut self.line);
        let kind = std::mem::replace(&mut self.kind, Line::Undecided);
        match &mut self.block {
            Block::Code { fence, lines, .. } => {
                if line.trim().starts_with(fence.as_str()) {
                    self.close_block();
                } else if !line.trim().is_empty() {
                    *lines += 1;
                }
                return;
            }
            Block::Table { rows } => {
                if line.trim_start().starts_with('|') {
                    *rows += usize::from(!is_table_rule(&line));
                    return;
                }
                self.close_block();
            }
            Block::Prose => {}
        }
        if kind == Line::Prose {
            if self.items > 0 {
                self.flush_prose();
            } else {
                // A line break inside a paragraph is only a space, unless the line reads as output.
                self.split_prose_at_line_end();
            }
            return;
        }
        let text = line.trim();
        if text.is_empty() {
            self.flush_prose();
        } else if text.starts_with("```") || text.starts_with("~~~") {
            self.flush_prose();
            self.end_list();
            self.end_raw();
            let fence: String = text.chars().take_while(|c| *c == '`' || *c == '~').collect();
            let lang = text[fence.len()..].split_whitespace().next().unwrap_or("").to_string();
            self.block = Block::Code { fence, lang, lines: 0 };
        } else if text.starts_with('|') {
            self.flush_prose();
            self.end_list();
            self.block = Block::Table { rows: 0 };
        } else if text.starts_with('#') {
            self.flush_prose();
            self.end_list();
        } else if is_stamped(text) {
            self.flush_prose();
            self.end_list();
            self.raw_lines += 1;
        }
    }

    fn close_block(&mut self) {
        let block = std::mem::replace(&mut self.block, Block::Prose);
        let text = match block {
            Block::Prose => return,
            Block::Code { lang, lines, .. } => describe_code(&lang, lines),
            Block::Table { rows } => format!("There's a table with {} on your screen.", plural(rows, "row")),
        };
        self.blocks += 1;
        if self.blocks <= BLOCKS_MENTIONED {
            self.emit(text);
        }
    }

    fn end_list(&mut self) {
        let skipped = std::mem::take(&mut self.skipped_items);
        self.items = 0;
        if skipped > 0 {
            self.emit(format!("Plus {} more on the screen.", inline::number(skipped as u64)));
        }
    }

    fn end_raw(&mut self) {
        let lines = std::mem::take(&mut self.raw_lines);
        if lines > 0 {
            self.emit(format!("There {} {} of output on your screen.", if lines == 1 { "is" } else { "are" }, plural(lines, "line")));
        }
    }

    fn split_prose_at_line_end(&mut self) {
        if looks_raw(&self.prose) {
            self.raw_lines += 1;
            self.prose.clear();
            return;
        }
        self.prose.push(' ');
        self.split_prose();
    }

    fn split_prose(&mut self) {
        while let Some(at) = boundary(&self.prose, !self.started) {
            let rest = self.prose.split_off(at);
            let mut chunk = std::mem::replace(&mut self.prose, rest.trim_start().to_string());
            // Cut before a conjunction: a comma keeps the voice from sounding finished.
            if chunk.ends_with(|c: char| c.is_alphanumeric() || c == '`' || c == '*') {
                chunk.push(',');
            }
            self.say(&chunk);
        }
    }

    fn flush_prose(&mut self) {
        let prose = std::mem::take(&mut self.prose);
        self.say(&prose);
    }

    fn say(&mut self, markdown: &str) {
        if markdown.trim().is_empty() {
            return;
        }
        if looks_raw(markdown) {
            self.raw_lines += 1;
            return;
        }
        self.end_raw();
        let text = clean(markdown);
        if !text.is_empty() {
            self.emit(text);
        }
    }

    fn emit(&mut self, text: String) {
        self.started = true;
        if self.over || self.words >= self.budget {
            self.over = true;
            self.held.push(text);
            return;
        }
        self.words += count(&text);
        self.out.push(text);
    }
}

pub fn count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn plural(n: usize, noun: &str) -> String {
    format!("{} {noun}{}", inline::number(n as u64), if n == 1 { "" } else { "s" })
}

fn describe_code(lang: &str, lines: usize) -> String {
    let name = match lang.to_ascii_lowercase().as_str() {
        "rs" | "rust" => "Rust ",
        "ts" | "typescript" | "tsx" => "TypeScript ",
        "js" | "javascript" | "jsx" => "JavaScript ",
        "py" | "python" => "Python ",
        "go" => "Go ",
        "json" | "jsonc" => "JSON ",
        "yaml" | "yml" => "YAML ",
        "sql" => "SQL ",
        "html" => "HTML ",
        "css" => "CSS ",
        "diff" | "patch" => return format!("There's a {} line diff on your screen.", inline::number(lines as u64)),
        "sh" | "bash" | "zsh" | "shell" | "console" | "powershell" => {
            return if lines <= 1 {
                "There's a command on your screen.".into()
            } else {
                format!("There are {} of shell commands on your screen.", plural(lines, "line"))
            };
        }
        _ => "",
    };
    format!("There's a {} line {name}block on your screen.", inline::number(lines as u64))
}

fn is_table_rule(line: &str) -> bool {
    line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) || line.trim().is_empty()
}

enum Marker<'a> {
    No,
    Maybe,
    Rule,
    Item(&'a str),
}

fn marker(text: &str) -> Marker<'_> {
    let first = text.chars().next().unwrap_or(' ');
    if matches!(first, '-' | '*' | '+' | '_') {
        if text.len() >= 3 && text.chars().all(|c| c == first || c == ' ') && text.matches(first).count() >= 3 {
            return Marker::Rule;
        }
        if text.len() == 1 || (text.chars().all(|c| c == first) && text.len() < 3 && first != '*') {
            return Marker::Maybe;
        }
        if first != '_' && text[1..].starts_with(' ') {
            let rest = text[2..].trim_start();
            // Wait for something after the marker, and take a task box with it.
            if rest.is_empty() || (rest.starts_with('[') && rest.len() < 4) {
                return Marker::Maybe;
            }
            let rest = ["[ ] ", "[x] ", "[X] "].iter().find_map(|mark| rest.strip_prefix(mark)).unwrap_or(rest);
            return Marker::Item(rest);
        }
        return Marker::No;
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return Marker::No;
    }
    let rest = &text[digits..];
    if rest.is_empty() || rest == "." || rest == ")" || rest == ". " || rest == ") " {
        return Marker::Maybe;
    }
    match rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
        Some(rest) => Marker::Item(rest),
        None => Marker::No,
    }
}

/// Where the next spoken chunk ends, if the text has reached a natural boundary.
///
/// The first chunk of a reply may end at a comma or before a conjunction: the voice needs the whole
/// chunk before its first sound, so a short opening is heard sooner.
fn boundary(text: &str, first: bool) -> Option<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let (mut code, mut depth, mut words) = (false, 0usize, 0usize);
    let mut in_word = false;
    for (i, &(at, ch)) in chars.iter().enumerate() {
        match ch {
            '`' => code = !code,
            '(' | '[' if !code => depth += 1,
            ')' | ']' if !code => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch.is_whitespace() {
            in_word = false;
            if !code && depth == 0 && words >= 6 && (first || words >= 24) && starts_conjunction(&text[at..]) {
                return Some(at);
            }
            continue;
        }
        if !in_word {
            in_word = true;
            words += 1;
        }
        if code || depth > 0 {
            continue;
        }
        // The next character must exist: "3." may become "3.5", "file." may become "file.rs".
        let Some(&(next, after)) = chars.get(i + 1) else { return None };
        match ch {
            '.' | '!' | '?' | '。' | '！' | '？' => {
                let rest = chars.iter().skip(i + 1).find(|c| !matches!(c.1, '*' | '"' | '”' | '_'));
                if let Some(&(end, after)) = rest
                    && after.is_whitespace()
                    && !abbreviation(&text[..at])
                {
                    return Some(end);
                }
            }
            ':' | ';' if after.is_whitespace() && words >= 3 => return Some(next),
            ',' | '—' if after.is_whitespace() && ((first && words >= 4) || words >= 18) => return Some(next),
            _ => {}
        }
    }
    None
}

fn starts_conjunction(text: &str) -> bool {
    [" and ", " but ", " because ", " so ", " which ", " when ", " while ", " that "].iter().any(|word| text.starts_with(word))
}

fn abbreviation(before: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
    matches!(word.to_ascii_lowercase().as_str(), "e.g" | "i.e" | "eg" | "ie" | "vs" | "etc" | "mr" | "ms" | "dr" | "approx" | "cf")
}

fn is_stamped(text: &str) -> bool {
    text.chars().take(10).filter(char::is_ascii_digit).count() >= 6
}

/// Log lines, stack traces and shell output that arrive without a code fence.
fn looks_raw(text: &str) -> bool {
    let text = text.trim();
    if text.len() < 12 {
        return false;
    }
    let outside: String = text.split('`').step_by(2).collect();
    let lower = text.to_ascii_lowercase();
    if ["at ", "$ ", "> ", "+++ ", "--- ", "@@ "].iter().any(|start| lower.starts_with(start)) && outside.contains(['/', ':', '$', '@']) && !text.ends_with('.') {
        return true;
    }
    if is_stamped(text) && text.contains(':') {
        return true;
    }
    let total = outside.chars().filter(|c| !c.is_whitespace()).count();
    let symbols = outside.chars().filter(|c| c.is_ascii_punctuation() && !matches!(c, '.' | ',' | '\'' | '"' | '*' | '-' | '?' | '!')).count();
    total >= 12 && symbols * 100 / total >= 18
}

#[cfg(test)]
mod tests;
