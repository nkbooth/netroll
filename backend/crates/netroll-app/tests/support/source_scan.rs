// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Reads this crate's own source as text, for the tests that hold a convention
//! no type can: the walk over `src/`, and the lexer that hides prose from them.

use std::path::PathBuf;

/// Every `.rs` file under the crate's `src/`, as (path relative to `src/`,
/// contents).
///
/// Walked at run time rather than a hand-listed set of `include_str!`s: a new
/// handler module under `src/http/` would be invisible to a fixed list, which is
/// the same "derived coverage that is actually restated" failure the source
/// scans exist to avoid. `CARGO_MANIFEST_DIR` is compile-time and does not depend on the
/// runner's working directory.
pub fn source_files() -> Vec<(String, String)> {
    source_files_of("netroll-app")
}

/// [`source_files`] for another crate of the workspace.
pub fn source_files_of(krate: &str) -> Vec<(String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(krate)
        .join("src");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read src/") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path
                    .strip_prefix(&root)
                    .expect("under src/")
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, std::fs::read_to_string(&path).expect("read source")));
            }
        }
    }
    assert!(
        out.len() > 5,
        "the src/ walk found only {} files — the walk itself is broken, and every \
         assertion below would be vacuous",
        out.len()
    );
    out.sort();
    out
}

/// Whether `chars[i..]` begins with `pat`.
pub fn starts(chars: &[char], i: usize, pat: &str) -> bool {
    pat.chars()
        .enumerate()
        .all(|(n, c)| chars.get(i + n) == Some(&c))
}

/// The index of the delimiter closing the one at `open`, or `None` when the
/// input is unbalanced from there on.
pub fn matching_close(chars: &[char], open: usize, opener: char, closer: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in chars.iter().enumerate().skip(open) {
        if *c == opener {
            depth += 1;
        } else if *c == closer {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The length in CHARS of the raw string literal starting at `i`, plain,
/// byte or C (`r"…"`, `r#"…"#`, `br##"…"##`, `cr"…"`), or `None` when there is none.
///
/// Refuses a trailing `r`/`br` of an identifier (`for`, `iter`, `usize`) being
/// read as a prefix.
///
/// Load-bearing, and the fixture now proves it: a raw string may contain a bare
/// `"`, so a scanner that does not recognise the `r#` prefix resumes reading
/// *code* in the middle of a string literal. The old fixture put its raw-string
/// payload where a naive scanner stripped it anyway, which made all 29 lines of
/// this function a dead guard.
fn raw_string_len(chars: &[char], i: usize) -> Option<usize> {
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
        return None;
    }
    let mut at = i;
    if matches!(chars.get(at), Some('b' | 'c')) {
        at += 1;
    }
    if chars.get(at) != Some(&'r') {
        return None;
    }
    at += 1;
    let first_hash = at;
    while chars.get(at) == Some(&'#') {
        at += 1;
    }
    let terminator = format!("\"{}", "#".repeat(at - first_hash));
    if chars.get(at) != Some(&'"') {
        return None;
    }
    at += 1;
    while at < chars.len() {
        if starts(chars, at, &terminator) {
            return Some(at + terminator.chars().count() - i);
        }
        at += 1;
    }
    None
}

/// The length in CHARS of the char literal starting at `i` (`'x'`, `'\n'`,
/// `'\''`, `'\u{2026}'`), or `None` when that `'` opens a LIFETIME (`'a`,
/// `'static`).
///
/// Skipped rather than ignored for one reason: an unskipped `'"'` would open a
/// phantom string literal and swallow the rest of the file, which would make
/// every scan that uses it vacuous. `'\''` once returned 3 for a four-char
/// literal, leaving a stray `'` behind — pinned directly by
/// `the_char_literal_scan_measures_every_escape`.
pub fn char_literal_len(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i + 1) == Some(&'\\') {
        // The escaped char comes first, so an escaped quote is not the closer.
        let mut at = i + 3;
        while at < chars.len() && chars[at] != '\'' {
            at += 1;
        }
        return (at < chars.len()).then_some(at + 1 - i);
    }
    (chars.get(i + 2) == Some(&'\'')).then_some(3)
}

/// The source with every COMMENT and the BODY of every string literal removed,
/// one space left where a block comment stood —
/// Rust code, and nothing that merely looks like it.
///
/// Not tidiness. On this project a register's guard has been **inverted** by
/// prose twice: once by a `///` doc comment quoting the shape the guard forbids,
/// and once by a `/* … */` block comment quoting the correct shape above a call
/// site that did the wrong thing. The docs in the scanned source quote the same
/// shapes, such as `AppQuery<` and `deny_unknown_fields`, so without this a scan
/// would count prose as code.
///
/// A small lexer rather than a list of rejected shapes, because the shape that
/// breaks a list is always the one not on it. It drops line comments (`//`,
/// `///`, `//!`), NESTED block comments (Rust permits `/* /* */ */`, so a
/// non-nesting scanner stops at the wrong `*/`), and the CONTENTS of ordinary,
/// raw and byte string literals.
///
/// **Every newline of the input survives, including newlines inside a multi-line
/// string literal**, and `the_lexer_never_loses_a_line` asserts that per source
/// file. That is the general tripwire for a failure the scans once had: a parse
/// that silently swallows part of a file reads as a pass.
pub fn code_only(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        if starts(&chars, i, "//") {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if starts(&chars, i, "/*") {
            // `as/**/Name` is two words to the compiler.
            out.push(' ');
            let mut depth = 0usize;
            while i < chars.len() {
                if starts(&chars, i, "/*") {
                    depth += 1;
                    i += 2;
                } else if starts(&chars, i, "*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        if let Some(consumed) = raw_string_len(&chars, i) {
            out.push_str("\"\"");
            for c in &chars[i..i + consumed] {
                if *c == '\n' {
                    out.push('\n');
                }
            }
            i += consumed;
            continue;
        }
        if chars[i] == '"' {
            let mut newlines = 0usize;
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                if chars.get(i) == Some(&'\n') {
                    newlines += 1;
                }
                i += 1;
            }
            i += 1;
            out.push_str("\"\"");
            for _ in 0..newlines {
                out.push('\n');
            }
            continue;
        }
        // A lifetime falls through to the default arm — see `char_literal_len`.
        if chars[i] == '\''
            && let Some(consumed) = char_literal_len(&chars, i)
        {
            out.push_str("' '");
            i += consumed;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where `word` stands as a whole identifier.
pub fn mentions(chars: &[char], word: &str) -> Vec<usize> {
    let len = word.chars().count();
    (0..chars.len())
        .filter(|&i| starts(chars, i, word))
        .filter(|&i| i == 0 || !is_ident(chars[i - 1]))
        .filter(|&i| chars.get(i + len).is_none_or(|c| !is_ident(*c)))
        .collect()
}

fn ident_from(chars: &[char], start: usize) -> String {
    chars[start..]
        .iter()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| is_ident(**c))
        .collect()
}

// Past a balanced `(…)`, `[…]` or, for a generic list, `<…>` that opens at `at`.
fn past_group(chars: &[char], at: usize) -> usize {
    let closer = match chars[at] {
        '(' => ')',
        '[' => ']',
        '<' => '>',
        _ => return at + 1,
    };
    matching_close(chars, at, chars[at], closer).map_or(chars.len(), |close| close + 1)
}

// The span of the item whose keyword is at `start`, through its closing brace.
// A `{` or `;` inside a parameter list or an array type is not the item's own.
fn block_end(chars: &[char], start: usize) -> usize {
    let mut at = start;
    while at < chars.len() {
        match chars[at] {
            '{' => return matching_close(chars, at, '{', '}').unwrap_or(chars.len()),
            ';' => return at,
            '(' | '[' => at = past_group(chars, at),
            _ => at += 1,
        }
    }
    chars.len()
}

// The type an `impl` at `start` is for, past its generic list.
fn impl_type(chars: &[char], start: usize) -> String {
    let after = start + "impl".len();
    let named = if chars.get(after) == Some(&'<') {
        past_group(chars, after)
    } else {
        after
    };
    ident_from(chars, named)
}

/// Where the statement or item around `at` begins: after the last `;` or brace.
/// The brace of an import's own list follows a `:` and is inside it.
pub fn statement_start(chars: &[char], at: usize) -> usize {
    (1..=at)
        .rev()
        .find(|&i| match chars[i - 1] {
            ';' | '}' => true,
            '{' => i < 2 || chars[i - 2] != ':',
            _ => false,
        })
        .unwrap_or(0)
}

/// Whether the next word at or after `from` is `word`.
pub fn next_word_is(chars: &[char], from: usize, word: &str) -> bool {
    ident_from(chars, from) == word
}

/// The word that ends before `at`, past any whitespace between them, or an empty
/// string when something other than a word stands there.
pub fn previous_word(chars: &[char], at: usize) -> String {
    let end = chars[..at]
        .iter()
        .rposition(|c| !c.is_whitespace())
        .map_or(0, |last| last + 1);
    let start = chars[..end]
        .iter()
        .rposition(|c| !is_ident(*c))
        .map_or(0, |before| before + 1);
    chars[start..end].iter().collect()
}

/// The outermost function around `at`, as `Type::name` in an `impl Type`, or
/// `None` outside every function. A function inside a `mod` or a `trait` keeps
/// that word in its name, so one that borrows a site's name is not the site.
pub fn enclosing_function(chars: &[char], at: usize) -> Option<String> {
    let covering = |word: &str| {
        mentions(chars, word)
            .into_iter()
            // `fn(…)` is a type and opens no item.
            .filter(|&start| !ident_from(chars, start + word.len()).is_empty() || word == "impl")
            .find(|&start| start < at && at < block_end(chars, start))
    };
    let function = covering("fn")?;
    let name = ident_from(chars, function + "fn".len());
    if let Some(outer) = ["mod", "trait"].into_iter().find(|w| covering(w).is_some()) {
        return Some(format!("{outer}::{name}"));
    }
    Some(match covering("impl") {
        Some(block) if block < function => format!("{}::{name}", impl_type(chars, block)),
        _ => name,
    })
}

/// `at` as `file:line`, for a message that names the breach.
pub fn at_line(file: &str, chars: &[char], at: usize) -> String {
    let line = 1 + chars[..at].iter().filter(|c| **c == '\n').count();
    format!("{file}:{line}")
}
