//! Makes one piece of markdown prose readable aloud: no markup, no raw paths, numbers as words.

/// Cleans inline markdown into plain spoken text. Empty when nothing in it can be said.
pub fn clean(markdown: &str) -> String {
    let mut out = String::new();
    let mut rest = markdown.trim();
    while let Some(ch) = rest.chars().next() {
        if ch == '`' {
            let ticks = rest.chars().take_while(|c| *c == '`').count();
            let body = &rest[ticks..];
            let fence = &rest[..ticks];
            if let Some(end) = body.find(fence) {
                push_word(&mut out, &code_span(&body[..end]));
                rest = &body[end + ticks..];
                // "`foo`s" and "`foo`." stay attached; anything else is its own word.
                continue;
            }
            rest = body;
            continue;
        }
        if ch == '!' && rest.starts_with("![") {
            rest = &rest[1..];
            if let Some((_, after)) = link(rest) {
                rest = after;
                continue;
            }
        }
        if ch == '[' {
            if let Some((label, after)) = link(rest) {
                push_word(&mut out, &clean_words(label));
                rest = after;
                continue;
            }
        }
        let end = rest.char_indices().skip(1).find(|(_, c)| matches!(c, '`' | '[' | '!')).map_or(rest.len(), |(at, _)| at);
        let piece = &rest[..end];
        let words = clean_words(piece);
        if piece.starts_with(|c: char| c.is_whitespace()) || out.is_empty() || words.starts_with(char::is_alphanumeric) && piece.starts_with(['*', '_', '(', '"']) {
            push_word(&mut out, &words);
        } else {
            out.push_str(&words);
        }
        rest = &rest[end..];
    }
    let mut text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    for (from, to) in [(" .", "."), (" ,", ","), (" :", ":"), (" ;", ";"), (" ?", "?"), (" !", "!")] {
        text = text.replace(from, to);
    }
    let text = text.trim_matches(|c: char| matches!(c, ',' | ';' | '-' | '—') || c.is_whitespace() && c != '.');
    if !text.chars().any(char::is_alphanumeric) {
        return String::new();
    }
    let mut text = text.to_string();
    if markdown.trim_end().ends_with(',') {
        text.push(',');
    } else if text.ends_with(':') {
        text.pop();
        text.push('.');
    } else if text.ends_with(char::is_alphanumeric) {
        text.push('.');
    }
    text
}

fn push_word(out: &mut String, word: &str) {
    if !out.is_empty() && !out.ends_with(' ') && !word.starts_with([' ', '.', ',', '?', '!', ':', ';', '\'']) {
        out.push(' ');
    }
    out.push_str(word);
}

/// `[label](target)` or `[label][ref]` at the start of `text`.
fn link(text: &str) -> Option<(&str, &str)> {
    let close = text.find(']')?;
    let label = &text[1..close];
    let after = &text[close + 1..];
    let (open, end) = match after.chars().next()? {
        '(' => ('(', ')'),
        '[' => ('[', ']'),
        _ => return None,
    };
    debug_assert!(after.starts_with(open));
    Some((label, &after[after.find(end)? + 1..]))
}

fn code_span(code: &str) -> String {
    let code = code.trim();
    if code.is_empty() {
        return String::new();
    }
    let letters = code.chars().filter(|c| c.is_alphanumeric()).count();
    let solid = code.chars().filter(|c| !c.is_whitespace()).count();
    let words = code.split_whitespace().count();
    if words > 7 || letters * 100 < solid * 55 {
        return "the code on your screen".into();
    }
    code.split_whitespace()
        .map(|word| token(word.trim_end_matches("()").trim_start_matches('-'), true))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&word.split('\n').map(|word| token(word, false)).collect::<Vec<_>>().join(" "));
    }
    out
}

/// One whitespace-free piece of text, with its punctuation kept around it.
fn token(word: &str, code: bool) -> String {
    match word {
        "->" | "→" | "=>" => return "to".into(),
        "&" | "&&" => return "and".into(),
        "=" | "==" | "===" => return "equals".into(),
        "+" => return "plus".into(),
        "-" | "–" | "—" => return ",".into(),
        "|" | "||" => return "or".into(),
        _ => {}
    }
    let word: String = word.chars().filter(|c| !matches!(c, '*' | '~' | '^' | '\\' | '`') && !is_pictograph(*c)).collect();
    let word = word.trim_matches(|c| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '“' | '”'));
    let word = if code { word } else { word.trim_matches('_') };
    let core = word.trim_end_matches(['.', ',', ':', ';', '!', '?', ')', '"', '”', '…']);
    let tail: String = word[core.len()..].chars().filter(|c| matches!(c, '.' | ',' | ':' | ';' | '!' | '?')).take(1).collect();
    if core.is_empty() {
        return tail;
    }
    let core = core.trim_matches(|c| matches!(c, '(' | ')' | '"'));
    match core {
        "e.g" => return "for example".into(),
        "i.e" => return "that is".into(),
        "etc" => return format!("and so on{tail}"),
        _ => {}
    }
    format!("{}{tail}", say_core(core))
}

fn say_core(core: &str) -> String {
    if core.contains("://") || core.starts_with("www.") {
        return "the link".into();
    }
    if let Some(digits) = core.strip_prefix('#')
        && let Ok(n) = digits.parse::<u64>()
    {
        return format!("number {}", number(n));
    }
    if is_hash(core) {
        return "a commit".into();
    }
    if let Some(spoken) = numeric(core) {
        return spoken;
    }
    if is_path(core) {
        return path(core);
    }
    if core.contains('/') || core.contains("::") || core.contains('_') || core.contains('=') || core.contains('.') || core.contains('@') || has_camel(core) {
        return core
            .split(|c: char| matches!(c, '/' | ':' | '_' | '=' | '.' | '@' | '#' | '&' | '+' | '(' | ')' | ','))
            .filter(|part| !part.is_empty())
            .map(split_camel)
            .collect::<Vec<_>>()
            .join(" ");
    }
    split_camel(core)
}

fn is_hash(word: &str) -> bool {
    (7..=64).contains(&word.len())
        && word.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
}

fn extension(name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let known = matches!(
        ext,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "rb" | "java" | "kt" | "swift" | "c" | "h" | "cc" | "cpp" | "cs" | "php" | "json" | "jsonc" | "toml" | "yaml" | "yml"
            | "md" | "mdx" | "txt" | "sql" | "sh" | "html" | "css" | "scss" | "lock" | "env" | "log" | "csv" | "xml" | "svg" | "png" | "vue" | "tf" | "proto" | "graphql" | "zig" | "lua" | "ini" | "cfg" | "conf" | "pdf"
    );
    known.then_some((stem, ext))
}

fn is_path(word: &str) -> bool {
    let name = word.split(':').next().unwrap_or(word);
    let last = name.rsplit('/').next().unwrap_or(name);
    extension(last).is_some() || (name.matches('/').count() >= 2) || name.starts_with("./") || name.starts_with("~/") || (name.starts_with('/') && name.len() > 1)
}

/// Only the file name is said; the folders are on the screen.
fn path(word: &str) -> String {
    let mut parts = word.split(':');
    let name = parts.next().unwrap_or(word).trim_end_matches('/');
    let last = name.rsplit('/').next().unwrap_or(name);
    let mut out = match extension(last) {
        Some((stem, ext)) => {
            let stem = say_core_plain(stem.trim_start_matches('.'));
            let ext = match ext {
                "json" | "jsonc" => "jason".into(),
                "toml" | "lock" | "log" | "env" | "java" | "swift" | "lua" | "zig" | "proto" | "vue" | "text" | "conf" => ext.to_string(),
                "yaml" | "yml" => "yaml".into(),
                "txt" => "text".into(),
                _ => ext.to_ascii_uppercase().chars().map(String::from).collect::<Vec<_>>().join(" "),
            };
            format!("{stem} dot {ext}").trim_start().to_string()
        }
        None => say_core_plain(last.trim_start_matches('.')),
    };
    if let Some(line) = parts.next().and_then(|line| line.parse::<u64>().ok()) {
        out.push_str(&format!(" line {}", number(line)));
    }
    out
}

fn say_core_plain(name: &str) -> String {
    name.split(['_', '-', '.']).filter(|part| !part.is_empty()).map(split_camel).collect::<Vec<_>>().join(" ")
}

fn has_camel(word: &str) -> bool {
    let chars: Vec<char> = word.chars().collect();
    chars.windows(2).any(|pair| pair[0].is_lowercase() && pair[1].is_uppercase())
}

fn split_camel(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::new();
    for (i, ch) in chars.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| chars[i]);
        let after = chars.get(i + 1);
        let split = match before {
            Some(before) => {
                (before.is_lowercase() && ch.is_uppercase())
                    || (before.is_uppercase() && ch.is_uppercase() && after.is_some_and(|c| c.is_lowercase()) && chars.len() - i > 2)
            }
            None => false,
        };
        if split {
            out.push(' ');
        }
        out.push(*ch);
    }
    out.split(' ').map(|part| part.parse::<u64>().map_or(part.to_string(), number)).collect::<Vec<_>>().join(" ")
}

/// Numbers with their units, versions, percentages and money.
fn numeric(word: &str) -> Option<String> {
    if !word.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '$' | '~' | '-' | '+' | 'v' | '≥' | '≤' | '<' | '>')) {
        return None;
    }
    let (prefix, body) = match word.chars().next()? {
        '-' => ("minus ", &word[1..]),
        '+' => ("plus ", &word[1..]),
        '≥' => ("at least ", &word['≥'.len_utf8()..]),
        '≤' => ("at most ", &word['≤'.len_utf8()..]),
        '$' => {
            let amount = plain_number(&word[1..])?;
            return Some(format!("{amount} dollars"));
        }
        'v' => ("version ", &word[1..]),
        _ => ("", word),
    };
    let split = body.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(body.len());
    let (digits, unit) = body.split_at(split);
    let value = plain_number(digits.trim_end_matches('.'))?;
    let one = digits == "1";
    let unit = match unit {
        "" => String::new(),
        "%" => " percent".into(),
        "ms" => if one { " millisecond" } else { " milliseconds" }.into(),
        "s" => if one { " second" } else { " seconds" }.into(),
        "m" => if one { " minute" } else { " minutes" }.into(),
        "h" => if one { " hour" } else { " hours" }.into(),
        "x" | "×" => " times".into(),
        "k" | "K" => " thousand".into(),
        "KB" | "kB" | "KiB" => " kilobytes".into(),
        "MB" | "MiB" => " megabytes".into(),
        "GB" | "GiB" => " gigabytes".into(),
        "px" => " pixels".into(),
        "st" | "nd" | "rd" | "th" => return Some(format!("{prefix}{digits}{unit}")),
        _ => {
            // "2-3" and "12/40" read as two numbers.
            for (mark, join) in [("-", " to "), ("–", " to "), ("/", " of ")] {
                if let Some(other) = unit.strip_prefix(mark)
                    && let Some(other) = numeric(other)
                {
                    return Some(format!("{prefix}{value}{join}{other}"));
                }
            }
            return None;
        }
    };
    Some(format!("{prefix}{value}{unit}"))
}

fn plain_number(text: &str) -> Option<String> {
    let text = if text.split(',').skip(1).all(|part| part.len() == 3) { text.replace(',', "") } else { return None };
    let parts: Vec<&str> = text.split('.').collect();
    if parts.iter().any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    match parts.as_slice() {
        [whole] => Some(number(whole.parse().ok()?)),
        [whole, fraction] => Some(format!("{} point {}", number(whole.parse().ok()?), digits(fraction))),
        _ => parts.iter().map(|part| part.parse().ok().map(number)).collect::<Option<Vec<_>>>().map(|parts| parts.join(" point ")),
    }
}

fn digits(text: &str) -> String {
    text.chars().filter_map(|c| c.to_digit(10)).map(|d| ONES[d as usize]).collect::<Vec<_>>().join(" ")
}

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

pub fn number(n: u64) -> String {
    let join = |head: String, rest: u64| if rest == 0 { head } else { format!("{head} {}", number(rest)) };
    match n {
        0..20 => ONES[n as usize].into(),
        20..100 if n % 10 == 0 => TENS[(n / 10) as usize].into(),
        20..100 => format!("{}-{}", TENS[(n / 10) as usize], ONES[(n % 10) as usize]),
        100..1_000 => join(format!("{} hundred", ONES[(n / 100) as usize]), n % 100),
        1_000..1_000_000 => join(format!("{} thousand", number(n / 1_000)), n % 1_000),
        1_000_000..1_000_000_000 => join(format!("{} million", number(n / 1_000_000)), n % 1_000_000),
        _ => n.to_string().chars().filter_map(|c| c.to_digit(10)).map(|d| ONES[d as usize]).collect::<Vec<_>>().join(" "),
    }
}

fn is_pictograph(c: char) -> bool {
    matches!(c as u32, 0x2190..=0x21FF if c != '→') || matches!(c as u32, 0x2300..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF | 0xFE0F | 0x200D)
}
