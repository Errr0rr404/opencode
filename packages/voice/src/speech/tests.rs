use super::*;

/// Streams `text` a few characters at a time, as a model would send it.
fn stream(text: &str, budget: usize) -> (Vec<String>, Chunker) {
    let mut chunker = Chunker::new(budget);
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    for part in chars.chunks(3) {
        out.extend(chunker.push(&part.iter().collect::<String>()));
    }
    out.extend(chunker.finish());
    (out, chunker)
}

fn say(text: &str) -> Vec<String> {
    stream(text, WORD_BUDGET).0
}

#[test]
fn speaks_the_first_sentence_before_the_reply_is_finished() {
    let mut chunker = Chunker::default();
    assert!(chunker.push("I found the").is_empty());
    assert_eq!(chunker.push(" bug. It is").to_vec(), ["I found the bug."]);
}

#[test]
fn opens_with_a_short_clause_and_keeps_later_sentences_whole() {
    assert_eq!(
        say("Looking at the login handler, the expiry check is missing. The test covers it, but only for new tokens."),
        ["Looking at the login handler,", "the expiry check is missing.", "The test covers it, but only for new tokens."]
    );
    assert_eq!(say("The login handler never checks the expiry date and old tokens still work.")[0], "The login handler never checks the expiry date,");
}

#[test]
fn describes_code_and_tables_instead_of_reading_them() {
    let code = format!("Here is the fix:\n\n```rust\n{}```\n\nRun it again.", "let x = 1;\n".repeat(24));
    assert_eq!(say(&code), ["Here is the fix.", "There's a twenty-four line Rust block on your screen.", "Run it again."]);
    assert_eq!(say("```bash\ncargo test\n```\n"), ["There's a command on your screen."]);
    assert_eq!(say("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nDone."), ["There's a table with two rows on your screen.", "Done."]);
}

#[test]
fn code_is_never_spoken_even_when_the_reply_is_cut_off() {
    let said = say("Look:\n```js\nconst secret = 'abc'\nconst b = 2").join(" ");
    assert!(!said.contains("secret"), "{said}");
    assert!(said.contains("two line JavaScript block"), "{said}");
}

#[test]
fn mentions_at_most_two_blocks() {
    let block = "```\nx\n```\n";
    assert_eq!(say(&block.repeat(5)).len(), 2);
}

#[test]
fn shortens_long_lists() {
    let list = "Changed files:\n\n- `src/login.rs`\n- the tests\n- the docs\n- four\n- five\n\nAll green.";
    assert_eq!(say(list), ["Changed files.", "login dot R S.", "the tests.", "the docs.", "Plus two more on the screen.", "All green."]);
}

#[test]
fn counts_log_lines_that_are_not_fenced() {
    let log = "It failed.\n\n2026-12-21 10:03:11 ERROR worker[3]: boom\n\n2026-12-21 10:03:12 ERROR worker[4]: boom\n\nI'll retry.";
    assert_eq!(say(log), ["It failed.", "There are two lines of output on your screen.", "I'll retry."]);
}

#[test]
fn leaves_long_replies_on_the_screen_until_asked() {
    let text = "This sentence has exactly seven words here. ".repeat(12);
    let (said, mut chunker) = stream(&text, 20);
    assert_eq!(said.len(), 4);
    assert_eq!(said[3], REST_NOTICE);
    assert_eq!(chunker.take_held().len(), 9);
    // A short remainder is simply said.
    let (said, _) = stream("One two three four five. Six seven eight nine ten. And that is all of it.", 8);
    assert_eq!(said.last().unwrap(), "And that is all of it.");
}

#[test]
fn does_not_split_inside_code_versions_or_abbreviations() {
    assert_eq!(say("Use `a. b` here."), ["Use a. b here."]);
    assert_eq!(say("Bump to 1.2.3 now."), ["Bump to one point two point three now."]);
    assert_eq!(say("Some tools, e.g. grep, work."), ["Some tools, for example grep,", "work."]);
}

#[test]
fn cleans_inline_markdown() {
    for (from, to) in [
        ("**Done**, see [the docs](https://x.y/z).", "Done, see the docs."),
        ("Open src/auth/login.rs:42 first", "Open login dot R S line forty-two first."),
        ("Renamed `getUser` to `fetch_user_by_id`", "Renamed get User to fetch user by id."),
        ("It took 120ms, 42% less", "It took one hundred twenty milliseconds, forty-two percent less."),
        ("Fixed in a1b2c3d4 ✅", "Fixed in a commit."),
        ("See https://example.com/a?b=c", "See the link."),
        ("Edit package.json", "Edit package dot jason."),
        ("PR #123 passed 12/40 checks", "PR number one hundred twenty-three passed twelve of forty checks."),
        ("The `HTTPServer` starts", "The HTTP Server starts."),
        ("🎉", ""),
        ("Run `cargo test --locked`.", "Run cargo test locked."),
    ] {
        assert_eq!(clean(from), to, "{from}");
    }
}

#[test]
fn headings_and_rules_are_silent() {
    assert_eq!(say("# Summary\n\nIt works.\n\n---\n\n## Next\n\nNothing."), ["It works.", "Nothing."]);
}
