// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Patterns as in a `.gitignore` file, for what Git leaves out and for the user's labels.

/// One pattern of a `.gitignore` file.
#[derive(Clone)]
pub(super) struct IgnoreRule {
    /// The folder of the file that holds it, relative to the project, ending with `/`.
    pub(super) folder: String,
    /// In lowercase: Git on Windows ignores case.
    pattern: String,
    /// `!pattern` takes a path back.
    pub(super) keep: bool,
    /// `pattern/` matches only folders.
    folders_only: bool,
    /// A pattern with a slash before its end matches from its folder; others match a name
    /// at any depth.
    anchored: bool,
}

pub(super) fn ignore_rules(text: &str, folder: &str) -> Vec<IgnoreRule> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            // Trailing spaces count only when escaped.
            let line = if line.ends_with("\\ ") {
                line
            } else {
                line.trim_end()
            };
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (keep, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line.strip_prefix('\\').unwrap_or(line)),
            };
            let folders_only = line.ends_with('/');
            let line = line.trim_end_matches('/');
            let anchored = line.contains('/');
            let pattern = line.trim_start_matches('/').to_lowercase();
            (!pattern.is_empty()).then(|| IgnoreRule {
                folder: folder.to_owned(),
                pattern,
                keep,
                folders_only,
                anchored,
            })
        })
        .collect()
}

/// Whether the last rule that matches this path leaves it out.
pub(super) fn ignored(rules: &[IgnoreRule], relative: &str, folder: bool) -> bool {
    if rules.is_empty() {
        return false;
    }
    let relative = relative.to_lowercase();
    let mut ignored = false;
    for rule in rules {
        if rule.folders_only && !folder {
            continue;
        }
        let Some(rest) = relative.strip_prefix(&rule.folder) else {
            continue;
        };
        let text = if rule.anchored {
            rest
        } else {
            rest.rsplit('/').next().unwrap_or(rest)
        };
        if glob(rule.pattern.as_bytes(), text.as_bytes()) {
            ignored = !rule.keep;
        }
    }
    ignored
}

/// One pattern as a line of a `.gitignore` file, for labels.
pub struct Pattern(IgnoreRule);

impl Pattern {
    /// None for an empty line, a comment and a pattern that takes a path back.
    pub fn new(text: &str) -> Option<Self> {
        let rule = ignore_rules(text, "").into_iter().next()?;
        (!rule.keep).then_some(Self(rule))
    }

    /// Whether it matches a file or a folder, or a folder above it.
    pub fn covers(&self, path: &str, folder: bool) -> bool {
        let rule = std::slice::from_ref(&self.0);
        path.match_indices('/')
            .any(|(end, _)| ignored(rule, &path[..end], true))
            || ignored(rule, path, folder)
    }
}

/// Git's wildcards: `*` and `?` within one name, `**` across folders, and `[a-z]` classes.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*', b'/', rest @ ..] => {
            glob(rest, text)
                || (0..text.len()).any(|at| text[at] == b'/' && glob(rest, &text[at + 1..]))
        }
        [b'*', b'*', rest @ ..] => (0..=text.len()).any(|at| glob(rest, &text[at..])),
        [b'*', rest @ ..] => {
            let name = text
                .iter()
                .position(|byte| *byte == b'/')
                .unwrap_or(text.len());
            (0..=name).any(|at| glob(rest, &text[at..]))
        }
        [b'?', rest @ ..] => {
            text.first().is_some_and(|byte| *byte != b'/') && glob(rest, &text[1..])
        }
        [b'[', rest @ ..] => {
            let Some(close) = rest.iter().skip(1).position(|byte| *byte == b']') else {
                return text.first() == Some(&b'[') && glob(rest, &text[1..]);
            };
            let (class, rest) = (&rest[..close + 1], &rest[close + 2..]);
            let Some(&byte) = text.first().filter(|byte| **byte != b'/') else {
                return false;
            };
            let (negated, class) = match class {
                [b'!' | b'^', class @ ..] => (true, class),
                _ => (false, class),
            };
            let mut found = false;
            let mut at = 0;
            while at < class.len() {
                if at + 2 < class.len() && class[at + 1] == b'-' {
                    found |= (class[at]..=class[at + 2]).contains(&byte);
                    at += 3;
                } else {
                    found |= class[at] == byte;
                    at += 1;
                }
            }
            found != negated && glob(rest, &text[1..])
        }
        [b'\\', escaped, rest @ ..] => text.first() == Some(escaped) && glob(rest, &text[1..]),
        [byte, rest @ ..] => text.first() == Some(byte) && glob(rest, &text[1..]),
    }
}
