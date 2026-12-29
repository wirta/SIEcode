// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::memory::{database, ensure_contained};
use crate::safe_save::Draft;
use crate::sha256;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) const MAX_FILE: u64 = 3 * 1024 * 1024;
const EXCLUDED: &[&str] = &[
    ".sieforge",
    ".sieforge-ipc",
    ".siecode",
    ".git",
    ".svn",
    "node_modules",
    "bin",
    "obj",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".idea",
    ".vs",
    ".next",
    ".cache",
    ".rust-tools",
    "target",
    ".aws",
    ".ssh",
    ".azure",
    ".gnupg",
    ".kube",
];
const SECRETS: &[&str] = &[
    ".env",
    "id_rsa",
    "id_ed25519",
    "credentials.json",
    "secrets.json",
    "id_ecdsa",
    "id_dsa",
    "credentials",
    ".netrc",
    "_netrc",
    ".npmrc",
    ".pypirc",
    ".htpasswd",
    ".git-credentials",
];
/// Kinds of files that hold keys, certificates with keys, or passwords.
const SECRET_KINDS: &[&str] = &[
    "pem", "key", "p8", "p12", "pfx", "ppk", "jks", "keystore", "kdbx", "tfvars", "tfstate",
];
/// How much of a file's beginning tells whether it is text.
const HEAD: u64 = 8 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Revert,
}

pub struct PendingFile {
    pub path: String,
    pub status: &'static str,
}

pub fn pending(project: &Path) -> Result<String, String> {
    use std::fmt::Write as _;
    let rows = pending_files(project)?;
    if rows.is_empty() {
        return Ok("No pending project changes.".into());
    }
    let mut output = String::new();
    for row in rows {
        let _ = writeln!(output, "[{}] {}", row.status, row.path);
    }
    Ok(output)
}

pub fn pending_files(project: &Path) -> Result<Vec<PendingFile>, String> {
    let mut output = Vec::new();
    if project
        .join(".siecode/local.sqlite")
        .try_exists()
        .map_err(error)?
    {
        let db = database(project)?;
        list_rows(
            project,
            &db,
            "SELECT path, expected FROM proposed_files ORDER BY path",
            "proposed",
            &mut output,
        )?;
        list_rows(
            project,
            &db,
            "SELECT path, expected FROM agent_backups ORDER BY path",
            "pending",
            &mut output,
        )?;
    }
    let db_path = database_path(project);
    if db_path.try_exists().map_err(error)? {
        let db = open(project, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'live_review')",
            [], |row| row.get(0),
        ).map_err(error)?;
        if exists {
            list_rows(
                project,
                &db,
                "SELECT path, expected FROM live_review ORDER BY path",
                "pending",
                &mut output,
            )?;
        }
    }
    Ok(output)
}

fn list_rows(
    project: &Path,
    db: &Connection,
    sql: &str,
    ready: &'static str,
    output: &mut Vec<PendingFile>,
) -> Result<(), String> {
    let mut statement = db.prepare(sql).map_err(error)?;
    let mut rows = statement.query([]).map_err(error)?;
    while let Some(row) = rows.next().map_err(error)? {
        let name: String = row.get(0).map_err(error)?;
        let expected: String = row.get(1).map_err(error)?;
        let matches = target(project, &name).and_then(|path| matches_digest(&path, &expected));
        let status = match matches {
            Ok(true) => ready,
            Ok(false) | Err(_) => "conflict",
        };
        output.push(PendingFile { path: name, status });
    }
    Ok(())
}

#[cfg(windows)]
pub fn decide_files(project: &Path, paths: &[String], decision: Decision) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            decide(project, path, decision).unwrap_or_else(|error| format!("{path}: {error}"))
        })
        .collect()
}

/// Approve every change the agents made, for the auto approve setting. Approving an edit
/// keeps the file as it is and only drops its backup, so an edit that a command, a cut-short
/// call or the user changed since is approved too. A proposal is written when approved, so
/// one whose file changed since stays for the user: writing it would undo that change.
pub fn approve_agent_changes(project: &Path) -> Result<Vec<String>, String> {
    let pending = pending_files(project)?;
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let proposals: Vec<String> = if project
        .join(".siecode/local.sqlite")
        .try_exists()
        .map_err(error)?
    {
        let db = database(project)?;
        let mut statement = db
            .prepare("SELECT path FROM proposed_files")
            .map_err(error)?;
        statement
            .query_map([], |row| row.get(0))
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)?
    } else {
        Vec::new()
    };
    let paths: Vec<String> = pending
        .into_iter()
        .filter(|file| file.status != "conflict" || !proposals.contains(&file.path))
        .map(|file| file.path)
        .collect();
    Ok(decide_files(project, &paths, Decision::Approve))
}

pub fn decide(project: &Path, name: &str, decision: Decision) -> Result<String, String> {
    let path = target(project, name)?;
    if project
        .join(".siecode/local.sqlite")
        .try_exists()
        .map_err(error)?
    {
        if let Some(result) = decide_proposal(project, name, &path, decision)? {
            return Ok(result);
        }
        if let Some(result) = decide_backup(project, name, &path, decision, false)? {
            return Ok(result);
        }
    }
    decide_backup(project, name, &path, decision, true)?
        .ok_or_else(|| format!("No pending backup for {name}"))
}

fn decide_backup(
    project: &Path,
    name: &str,
    path: &Path,
    decision: Decision,
    legacy: bool,
) -> Result<Option<String>, String> {
    let (mut db, table) = if legacy {
        (
            open(project, OpenFlags::SQLITE_OPEN_READ_WRITE)?,
            "live_review",
        )
    } else {
        (database(project)?, "agent_backups")
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    type Backup = (Option<Vec<u8>>, Option<u32>, String);
    let backup: Option<Backup> = tx
        .query_row(
            &format!("SELECT original, mode, expected FROM {table} WHERE path = ?1"),
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(error)?;
    let Some((original, mode, expected)) = backup else {
        return Ok(None);
    };

    if matches!(decision, Decision::Revert) {
        replace(project, name, path, original.as_deref(), mode, &expected)?;
    }

    tx.execute(&format!("DELETE FROM {table} WHERE path = ?1"), [name])
        .map_err(error)?;
    tx.commit().map_err(error)?;
    let verb = match decision {
        Decision::Approve => "Approved",
        Decision::Revert => "Restored",
    };
    let result = format!("{verb}: {name}");
    Ok(Some(result))
}

/// The files an agent is about to edit, backed up for review.
pub struct Captured {
    pub paths: Vec<String>,
    /// Files with an unreviewed change that something other than the agent's edits, such as
    /// a command, changed since. Their review keeps the content from before the first edit.
    pub changed_outside: Vec<String>,
}

/// Back up the files an agent is about to edit. A file already under review keeps the backup
/// from before its first edit, so its review shows everything since, also changes that a
/// command made in between.
#[cfg(windows)]
pub fn capture_agent_files(project: &Path, paths: &[&str]) -> Result<Captured, String> {
    if paths.is_empty() || paths.len() > 32 {
        return Err("File approval requires between one and 32 named paths".into());
    }
    let mut db = database(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let mut captured = Vec::new();
    let mut changed_outside = Vec::new();
    for path in paths {
        let path = crate::windows_path(PathBuf::from(path));
        let relative = if path.is_absolute() {
            path.strip_prefix(project)
                .map_err(|_| "Agent proposed a file outside the active project")?
        } else {
            &path
        };
        let name = relative
            .to_str()
            .ok_or("Agent proposed a non-UTF-8 path")?
            .replace('\\', "/");
        if captured.contains(&name) {
            continue;
        }
        let path = target(project, &name)?;
        let proposed: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM proposed_files WHERE path = ?1)",
                [&name],
                |row| row.get(0),
            )
            .map_err(error)?;
        if proposed || has_legacy_entry(project, &name)? {
            return Err(format!(
                "Review the previous change to {name} before editing it again"
            ));
        }
        let current = read_bytes(&path)?;
        let expected = digest(current.as_deref());
        let existing: Option<String> = tx
            .query_row(
                "SELECT expected FROM agent_backups WHERE path = ?1",
                [&name],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?;
        // An edit that was cut short is still waiting to be checked.
        let known = existing.as_deref().map(|existing| {
            existing
                .strip_prefix("unverified:")
                .unwrap_or(existing)
                .to_owned()
        });
        if known.is_some_and(|known| known != expected) {
            changed_outside.push(name.clone());
        }
        let mode = file_mode(&path);
        tx.execute(
            "INSERT INTO agent_backups(path, original, mode, expected) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(path) DO UPDATE SET expected = excluded.expected",
            rusqlite::params![name, current, mode, format!("unverified:{expected}")],
        )
        .map_err(error)?;
        captured.push(name);
    }
    tx.commit().map_err(error)?;
    Ok(Captured {
        paths: captured,
        changed_outside,
    })
}

#[cfg(windows)]
pub fn finish_agent_files(project: &Path, paths: &[String], verified: bool) -> Result<(), String> {
    let mut db = database(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    for name in paths {
        let target_path = target(project, name)?;
        let (original, pending): (Option<Vec<u8>>, String) = tx.query_row(
            "SELECT original, expected FROM agent_backups WHERE path = ?1 AND expected LIKE 'unverified:%'",
            [name], |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(error)?;
        let current = read_bytes(&target_path)?;
        if original == current {
            tx.execute(
                "DELETE FROM agent_backups WHERE path = ?1 AND expected = ?2",
                rusqlite::params![name, pending],
            )
            .map_err(error)?;
        } else {
            let actual = digest(current.as_deref());
            if verified || pending.strip_prefix("unverified:") == Some(actual.as_str()) {
                tx.execute(
                    "UPDATE agent_backups SET expected = ?2 WHERE path = ?1 AND expected = ?3",
                    rusqlite::params![name, actual, pending],
                )
                .map_err(error)?;
            }
        }
    }
    tx.commit().map_err(error)?;
    Ok(())
}

pub fn snapshot(project: &Path, name: &str) -> Result<String, String> {
    let path = target(project, name)?;
    Ok(digest(read_bytes(&path)?.as_deref()))
}

pub fn propose_batch(
    project: &Path,
    files: &[(&str, &str, Option<&str>)],
) -> Result<String, String> {
    let mut db = database(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let mut names = Vec::new();
    for &(name, text, base) in files {
        let (expected, text) = prepare_proposal(project, name, text, base)?;
        let changed = tx
            .execute(
                "INSERT INTO proposed_files(path, expected, content)
             SELECT ?1, ?2, ?3 WHERE NOT EXISTS(SELECT 1 FROM agent_backups WHERE path = ?1)
             ON CONFLICT(path) DO NOTHING",
                rusqlite::params![name, expected, text.as_bytes()],
            )
            .map_err(error)?;
        if changed == 0 {
            return Err(format!("Resolve the existing proposal for {name} first"));
        }
        names.push(name);
    }
    tx.commit().map_err(error)?;
    Ok(format!(
        "Proposals queued for explicit review:\n{}",
        names.join("\n")
    ))
}

fn prepare_proposal(
    project: &Path,
    name: &str,
    text: &str,
    base: Option<&str>,
) -> Result<(String, String), String> {
    let path = target(project, name)?;
    if text.len() as u64 > MAX_FILE {
        return Err("Proposed file exceeds the text-tool size limit".into());
    }
    let current = read_bytes(&path)?;
    let expected = digest(current.as_deref());
    if base.is_some_and(|base| base != expected) {
        return Err("The project file changed while the agent prepared the proposal".into());
    }
    if current
        .as_deref()
        .is_some_and(|bytes| std::str::from_utf8(bytes).is_err())
    {
        return Err("Only UTF-8 project files can receive text proposals".into());
    }
    let text = if current
        .as_deref()
        .is_some_and(|bytes| bytes.windows(2).any(|pair| pair == b"\r\n"))
    {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.into()
    };
    if text.len() as u64 > MAX_FILE {
        return Err(
            "Proposed file exceeds the text-tool size limit after newline conversion".into(),
        );
    }
    if has_legacy_entry(project, name)? {
        return Err("Resolve the existing SIEForge backup for this file first".into());
    }
    Ok((expected, text))
}

fn has_legacy_entry(project: &Path, name: &str) -> Result<bool, String> {
    if !database_path(project).try_exists().map_err(error)? {
        return Ok(false);
    }
    let db = open(project, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'live_review')",
        [], |row| row.get(0),
    ).map_err(error)?;
    if !exists {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_review WHERE path = ?1 COLLATE NOCASE)",
        [name],
        |row| row.get(0),
    )
    .map_err(error)
}

/// Accept native absolute paths inside the project without widening access.
pub fn project_relative(project: &Path, raw: &str) -> Result<String, String> {
    let path = raw.replace('\\', "/");
    let root = project.to_string_lossy().replace('\\', "/");
    let inside = path
        .get(..root.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(&root))
        .map(|_| &path[root.len()..]);
    let relative = match inside {
        Some("") => ".",
        Some(rest) if rest.starts_with('/') => rest.trim_start_matches('/'),
        _ => path.strip_prefix("./").unwrap_or(&path),
    };
    let relative = relative.trim_end_matches('/');
    if relative == "." {
        return Ok(".".into());
    }
    target(project, relative)?;
    Ok(relative.into())
}

pub fn read_lossy(project: &Path, name: &str) -> Result<String, String> {
    read_up_to(project, name, MAX_FILE)
}

/// A file's text up to a size, with what its encoding does not explain replaced.
pub fn read_up_to(project: &Path, name: &str, limit: u64) -> Result<String, String> {
    let bytes =
        read_limited(&target(project, name)?, limit)?.ok_or("Project file does not exist")?;
    Ok(decode(bytes))
}

fn decode(bytes: Vec<u8>) -> String {
    let wide = |unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes.as_slice() {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ => String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
    }
}

/// Whether a file is text, by how it begins. A private key is not taken as text, whatever the
/// file is called, so that it is not read into an index or a search.
pub fn is_text(project: &Path, name: &str) -> Result<bool, String> {
    let mut head = Vec::new();
    File::open(target(project, name)?)
        .map_err(error)?
        .take(HEAD)
        .read_to_end(&mut head)
        .map_err(error)?;
    if head.starts_with(b"%PDF-") {
        return Ok(false);
    }
    let text = decode(head);
    if text.starts_with("-----BEGIN") && text.contains("PRIVATE KEY-----") {
        return Ok(false);
    }
    // Compressed and compiled data is full of control characters, which text hardly has.
    let controls = text
        .chars()
        .filter(|c| c.is_ascii_control() && !matches!(c, '\t' | '\n' | '\r' | '\x0c' | '\x1b'))
        .count();
    Ok(!text.contains('\0') && controls * 50 <= text.chars().count())
}

/// Apply exact replacements in order. Nothing is written unless every one matches.
pub fn edit(project: &Path, name: &str, edits: &[(&str, &str)]) -> Result<Value, String> {
    let before = read_bytes(&target(project, name)?)?.ok_or("Project file does not exist")?;
    let mut text = String::from_utf8(before.clone()).map_err(|_| "Project file is not UTF-8")?;
    let mut loose = Vec::new();
    for (index, (old, new)) in edits.iter().enumerate() {
        let (mut old, mut new) = (normalized(old), normalized(new));
        let number = index + 1;
        if old.is_empty() {
            return Err(format!(
                "Edit {number}: the old fragment is empty. No changes applied."
            ));
        }
        let source = normalized(&text);
        let mut count = source.matches(&old).count();
        if count == 0 {
            // Small models miscount spaces. One place that matches line by line, apart from
            // indentation and trailing spaces, is taken as meant, and the new text is indented
            // as the file is.
            if let Some((first, lines, actual)) = loose_match(&source, &old) {
                new = reindented(&new, &old, &actual);
                old = actual;
                count = 1;
                loose.push(format!("{number} (lines {first}-{})", first + lines - 1));
            }
        }
        if count != 1 {
            return Err(format!(
                "Edit {number}: expected exactly one matching block, found {count}. No changes applied.{}",
                near_miss(&source, &old)
            ));
        }
        let start = source.find(&old).expect("counted match");
        // Map back to the original bytes so untouched line endings survive exactly.
        let from = original_offset(&text, start);
        let to = original_offset(&text, start + old.len());
        let local = &text[from..to];
        let newline = dominant_newline(if local.contains(['\r', '\n']) {
            local
        } else {
            &text
        });
        let new = new.replace('\n', newline);
        text.replace_range(from..to, &new);
    }
    let mut result = write_live(project, name, Some(before), text.into_bytes())?;
    result["edit_count"] = json!(edits.len());
    if !loose.is_empty() {
        result["notice"] = json!(format!(
            "Edit {} matched only when indentation was ignored; it was applied there. Read the lines if indentation matters.",
            loose.join(", ")
        ));
    }
    Ok(result)
}

/// The one place whose lines equal the fragment's lines apart from surrounding spaces: its first
/// line number, its line count and its exact text. None when there is no such place or several.
fn loose_match(source: &str, old: &str) -> Option<(usize, usize, String)> {
    let wanted: Vec<&str> = old
        .trim_end_matches('\n')
        .split('\n')
        .map(str::trim)
        .collect();
    let lines: Vec<&str> = source.split('\n').collect();
    let same = |start: usize| {
        lines.len() >= start + wanted.len()
            && wanted
                .iter()
                .zip(&lines[start..])
                .all(|(want, line)| *want == line.trim())
    };
    let mut starts = (0..lines.len()).filter(|&start| same(start));
    let start = starts.next()?;
    if starts.next().is_some() || wanted.iter().all(|line| line.is_empty()) {
        return None;
    }
    let mut actual = lines[start..start + wanted.len()].join("\n");
    if old.ends_with('\n') {
        actual.push('\n');
    }
    Some((start + 1, wanted.len(), actual))
}

/// The new text shifted by the indentation the old fragment lacked or had too much of.
fn reindented(new: &str, old: &str, actual: &str) -> String {
    let indent = |text: &str| -> String {
        let line = text
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        line[..line.len() - line.trim_start().len()].to_owned()
    };
    let (meant, wrote) = (indent(actual), indent(old));
    let shift = |line: &str| -> String {
        if line.trim().is_empty() {
            line.to_owned()
        } else if let Some(extra) = meant.strip_prefix(wrote.as_str()) {
            format!("{extra}{line}")
        } else if let Some(extra) = wrote.strip_prefix(meant.as_str()) {
            line.strip_prefix(extra).unwrap_or(line).to_owned()
        } else {
            line.to_owned()
        }
    };
    new.split('\n').map(shift).collect::<Vec<_>>().join("\n")
}

/// Where an old fragment that matched no block or several almost is, so the next edit can hit it.
fn near_miss(source: &str, old: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let wanted: Vec<&str> = old.lines().map(str::trim).collect();
    let line_of = |offset: usize| source[..offset].matches('\n').count() + 1;
    let found: Vec<usize> = source
        .match_indices(old)
        .map(|(at, _)| line_of(at))
        .collect();
    if found.len() > 1 {
        let places: Vec<String> = found.iter().take(8).map(usize::to_string).collect();
        return format!(
            " It occurs at lines {}. Include more surrounding lines to choose one.",
            places.join(", ")
        );
    }
    // The lines that share most words with the fragment's first line.
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let Some(first) = wanted.iter().find(|line| !line.is_empty()) else {
        return String::new();
    };
    let first = words(first);
    let best = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let have = words(line);
            (
                first.iter().filter(|word| have.contains(word)).count(),
                index,
            )
        })
        .max_by_key(|(shared, index)| (*shared, std::cmp::Reverse(*index)));
    match best {
        Some((shared, index)) if shared * 2 >= first.len().max(1) => {
            let end = (index + wanted.len() + 2).min(lines.len()).min(index + 15);
            let shown: Vec<String> = (index..end)
                .map(|at| format!("{}: {}", at + 1, lines[at]))
                .collect();
            format!(
                " The closest text is at line {}. Read it again before the next edit:\n{}",
                index + 1,
                shown.join("\n")
            )
        }
        _ => " Nothing similar was found; read the file again.".into(),
    }
}

pub fn write(project: &Path, name: &str, content: &str) -> Result<Value, String> {
    let before = read_bytes(&target(project, name)?)?;
    let content = match &before {
        Some(before) if before != content.as_bytes() && !before.is_empty() => {
            normalized(content).replace('\n', dominant_newline(&String::from_utf8_lossy(before)))
        }
        _ => content.to_owned(),
    };
    write_live(project, name, before, content.into_bytes())
}

/// Commit the backup before touching the file. A crash in between leaves a
/// conflict to review, never an unrecoverable file.
fn write_live(
    project: &Path,
    name: &str,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
) -> Result<Value, String> {
    if after.len() as u64 > MAX_FILE {
        return Err("The content exceeds the text-tool size limit".into());
    }
    let path = target(project, name)?;
    let old_digest = digest(before.as_deref());
    let new_digest = digest(Some(&after));
    if has_legacy_entry(project, name)? {
        return Err(format!(
            "Review the pending SIEForge change to {name} before editing it"
        ));
    }
    let mut db = database(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let proposed: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM proposed_files WHERE path = ?1)",
            [name],
            |row| row.get(0),
        )
        .map_err(error)?;
    if proposed {
        return Err(format!(
            "Review the pending proposal for {name} before editing it"
        ));
    }
    let pending: Option<(Option<Vec<u8>>, String)> = tx
        .query_row(
            "SELECT original, expected FROM agent_backups WHERE path = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(error)?;
    if pending
        .as_ref()
        .is_some_and(|(_, expected)| *expected != old_digest)
    {
        return Err(format!(
            "{name} changed outside SIECode. The user must approve the current version before it is edited."
        ));
    }
    if before.as_ref() == Some(&after) {
        return Ok(json!({
            "path":name, "changed":false, "readback_verified":true,
            "reason":"The content is identical to the existing file."
        }));
    }
    let mode = file_mode(&path);
    tx.execute(
        "INSERT INTO agent_backups(path, original, mode, expected) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(path) DO UPDATE SET expected = excluded.expected",
        rusqlite::params![name, before, mode, new_digest],
    )
    .map_err(error)?;
    tx.commit().map_err(error)?;
    let written = replace(project, name, &path, Some(&after), mode, &old_digest);
    if let Err(problem) = written {
        // Undo the journal entry only while the file itself is still untouched.
        if matches_digest(&path, &old_digest).unwrap_or(false) {
            match &pending {
                Some((_, expected)) => db.execute(
                    "UPDATE agent_backups SET expected = ?2 WHERE path = ?1",
                    [name, expected],
                ),
                None => db.execute("DELETE FROM agent_backups WHERE path = ?1", [name]),
            }
            .map_err(error)?;
        }
        return Err(problem);
    }
    if pending.is_some_and(|(original, _)| original.as_ref() == Some(&after)) {
        db.execute("DELETE FROM agent_backups WHERE path = ?1", [name])
            .map_err(error)?;
    }
    Ok(json!({
        "path":name, "changed":true, "created":before.is_none(), "readback_verified":true,
        "bytes":after.len(), "after_sha256":new_digest,
        "diff":unified_diff(name, before.as_deref(), Some(&after))
    }))
}

fn file_mode(path: &Path) -> Option<u32> {
    fs::metadata(path).ok().map(|info| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            info.permissions().mode()
        }
        #[cfg(not(unix))]
        {
            if info.permissions().readonly() {
                0o444
            } else {
                0o644
            }
        }
    })
}

fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn original_offset(text: &str, normalized: usize) -> usize {
    let bytes = text.as_bytes();
    let mut offset = 0;
    for _ in 0..normalized {
        offset += if bytes[offset..].starts_with(b"\r\n") {
            2
        } else {
            1
        };
    }
    offset
}

fn dominant_newline(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    let cr = text.matches('\r').count() - crlf;
    if crlf > lf && crlf >= cr {
        "\r\n"
    } else if cr > lf {
        "\r"
    } else {
        "\n"
    }
}

fn unified_diff(name: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let text =
        |bytes: Option<&[u8]>| String::from_utf8_lossy(bytes.unwrap_or_default()).into_owned();
    let label = |side: &str, bytes: Option<&[u8]>| {
        bytes.map_or_else(|| "/dev/null".to_owned(), |_| format!("{side}/{name}"))
    };
    let (old, new) = (text(before), text(after));
    similar::TextDiff::configure()
        .timeout(std::time::Duration::from_secs(2))
        .diff_lines(&old, &new)
        .unified_diff()
        .header(&label("before", before), &label("after", after))
        .to_string()
}

pub fn read_project_text(project: &Path, name: &str) -> Result<String, String> {
    let path = target(project, name)?;
    let content = read_bytes(&path)?.ok_or("Project file does not exist")?;
    let text = String::from_utf8(content).map_err(|_| "Project file is not UTF-8")?;
    Ok(text)
}

pub fn preview(project: &Path, name: &str) -> Result<String, String> {
    let path = target(project, name)?;
    let current = read_bytes(&path)?;
    let mut native_backup: Option<Option<Vec<u8>>> = None;
    let proposed: Option<Vec<u8>> = if project
        .join(".siecode/local.sqlite")
        .try_exists()
        .map_err(error)?
    {
        let db = database(project)?;
        native_backup = db
            .query_row(
                "SELECT original FROM agent_backups WHERE path = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?;
        db.query_row(
            "SELECT content FROM proposed_files WHERE path = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()
        .map_err(error)?
    } else {
        None
    };
    let (before, after) = if let Some(proposed) = proposed {
        (current, Some(proposed))
    } else if let Some(backup) = native_backup {
        (backup, current)
    } else {
        let backup: Option<Vec<u8>> = open(project, OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .query_row(
                "SELECT original FROM live_review WHERE path = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?
            .ok_or("No pending content for this path")?;
        (backup, current)
    };
    Ok(unified_diff(name, before.as_deref(), after.as_deref()))
}

fn decide_proposal(
    project: &Path,
    name: &str,
    path: &Path,
    decision: Decision,
) -> Result<Option<String>, String> {
    let mut db = database(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let row: Option<(String, Vec<u8>)> = tx
        .query_row(
            "SELECT expected, content FROM proposed_files WHERE path = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(error)?;
    let Some((expected, content)) = row else {
        return Ok(None);
    };
    if matches!(decision, Decision::Approve) {
        let mode = file_mode(path);
        replace(project, name, path, Some(&content), mode, &expected)?;
    }
    tx.execute("DELETE FROM proposed_files WHERE path = ?1", [name])
        .map_err(error)?;
    tx.commit().map_err(error)?;
    let verb = match decision {
        Decision::Approve => "Applied proposal",
        Decision::Revert => "Discarded proposal",
    };
    let result = format!("{verb}: {name}");
    Ok(Some(result))
}

fn replace(
    project: &Path,
    name: &str,
    path: &Path,
    original: Option<&[u8]>,
    mode: Option<u32>,
    expected: &str,
) -> Result<(), String> {
    let draft = if let Some(bytes) = original {
        if bytes.len() as u64 > MAX_FILE {
            return Err("The project backup exceeds the supported file size".into());
        }
        let parent = path.parent().ok_or("Missing review file parent")?;
        fs::create_dir_all(parent).map_err(error)?;
        target(project, name)?;
        let draft = Draft::new(path, bytes).map_err(error)?;
        set_mode(draft.path(), mode)?;
        Some(draft)
    } else {
        None
    };
    let current_path = target(project, name)?;
    if current_path != path || !matches_digest(path, expected)? {
        return Err(format!(
            "Operation refused because the project file changed: {name}"
        ));
    }
    match draft {
        Some(draft) => draft.publish(),
        None => fs::remove_file(path),
    }
    .map_err(error)?;
    if read_bytes(path)?.as_deref() != original {
        return Err(format!("Restored bytes could not be verified: {name}"));
    }
    Ok(())
}

fn set_mode(path: &Path, mode: Option<u32>) -> Result<(), String> {
    if let Some(mode) = mode {
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            fs::Permissions::from_mode(mode)
        };
        #[cfg(not(unix))]
        let permissions = {
            let mut permissions = fs::metadata(path).map_err(error)?.permissions();
            permissions.set_readonly(mode & 0o200 == 0);
            permissions
        };
        fs::set_permissions(path, permissions).map_err(error)?;
    }
    Ok(())
}

fn matches_digest(path: &Path, expected: &str) -> Result<bool, String> {
    Ok(digest(read_bytes(path)?.as_deref()) == expected)
}

fn digest(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(|| "missing".into(), sha256::hex)
}

pub fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    read_limited(path, MAX_FILE)
}

fn read_limited(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(error(err)),
        Ok(info) if !info.is_file() || info.len() > limit => {
            return Err("Review requires a regular file within the text-tool size limit".into());
        }
        Ok(_) => {}
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(error)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > limit {
        return Err("Review file grew beyond the text-tool size limit".into());
    }
    Ok(Some(bytes))
}

pub fn target(project: &Path, name: &str) -> Result<PathBuf, String> {
    if name.contains(['\\', ':', '\0']) {
        return Err("Invalid review path".into());
    }
    let workspace_file = match name
        .strip_prefix(".siecode/")
        .map(|s| s.split('/').collect::<Vec<_>>())
    {
        Some(parts) => match parts.as_slice() {
            [file] | ["reports", file] => file.ends_with(".md"),
            ["scratch", file] => file.contains('.') && !file.starts_with('.'),
            _ => false,
        },
        None => false,
    };
    let mut path = project.to_path_buf();
    let mut components = name.split('/').peekable();
    while let Some(part) = components.next() {
        // Only relax the first component. Keep the same containment, secret,
        // device name, backup and undo checks as ordinary project files.
        if !(workspace_file && path == project && part == ".siecode")
            && !allowed_component(part, components.peek().is_none())
        {
            return Err(format!("Excluded review path: {name}"));
        }
        path.push(part);
        // A missing folder has nothing to resolve; it is checked again after creation.
        if path.symlink_metadata().is_ok() {
            ensure_contained(project, &path)?;
        }
    }
    Ok(path)
}

pub fn allowed_component(part: &str, file: bool) -> bool {
    let folded = part.to_ascii_lowercase();
    !(part.is_empty()
        || part.ends_with(['.', ' '])
        || EXCLUDED.contains(&folded.as_str())
        || devices(&folded)
        || (file
            && (SECRETS.contains(&folded.as_str())
                || folded.starts_with(".env.")
                || folded
                    .rsplit_once('.')
                    .is_some_and(|(_, kind)| SECRET_KINDS.contains(&kind)))))
}

fn devices(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn database_path(project: &Path) -> PathBuf {
    project.join(".sieforge").join("memory.sqlite")
}

fn open(project: &Path, flags: OpenFlags) -> Result<Connection, String> {
    let path = database_path(project);
    ensure_contained(project, &path)?;
    Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(error)
}

fn error(message: impl std::fmt::Display) -> String {
    format!("SIEForge review: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_off_only_in_indentation_is_applied_where_it_fits() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let path = project.join("a.py");
        fs::write(
            &path,
            "def f():\r\n    if x:\r\n        y()\r\n    return 1\r\n",
        )
        .unwrap();
        // Written without the function's indentation: the new lines get it.
        let edits = [("if x:\n    y()", "if x:\n    z()\n    w()")];
        let result = edit(project, "a.py", &edits).unwrap();
        assert!(result["notice"].as_str().unwrap().contains("lines 2-3"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "def f():\r\n    if x:\r\n        z()\r\n        w()\r\n    return 1\r\n"
        );
        // Several places that fit loosely are not guessed between.
        fs::write(&path, "  a\n b\n  a\n b\n").unwrap();
        assert!(edit(project, "a.py", &[("a\nb", "c")]).is_err());
    }

    #[test]
    fn a_missed_edit_shows_where_the_text_is() {
        let source =
            "fn one() {\n    let a = 1;\n    let b = 2;\n}\nfn two() {\n    let a = 1;\n}\n";
        // Several matches: where they are.
        assert!(near_miss(source, "    let a = 1;").contains("lines 2, 6"));
        // A changed word: the closest lines, numbered.
        let hint = near_miss(source, "    let b = 3;");
        assert!(hint.contains("closest text is at line 3"), "{hint}");
        assert!(near_miss(source, "nothing like this").contains("Nothing similar"));
    }

    #[test]
    #[cfg(windows)]
    fn reports_and_scratch_are_reviewable_but_storage_is_private() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        for name in [
            ".siecode/Review-1.0.md",
            ".siecode/reports/analysis.md",
            ".siecode/scratch/check.py",
        ] {
            let files = capture_agent_files(project, &[name]).unwrap();
            let path = project.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "report").unwrap();
            finish_agent_files(project, &files.paths, true).unwrap();
            decide(project, name, Decision::Revert).unwrap();
            assert!(!path.exists());
        }
        assert!(!allowed_component(".siecode", false));
        for name in [
            ".siecode/local.sqlite",
            ".siecode/debug/siecode-feedback.md",
            ".siecode/../unsafe.md",
            ".siecode/scratch/.env",
            ".siecode/reports/con.md",
            ".siecode/reports/../local.sqlite",
            ".siecode/scratch/id_rsa.pem",
            ".siecode/a.md:stream",
        ] {
            assert!(capture_agent_files(project, &[name]).is_err(), "{name}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn agent_approval_journal_reverts_confirmed_bytes_only() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let path = project.join("a.txt");
        fs::write(&path, b"before").unwrap();
        let files = capture_agent_files(project, &[path.to_str().unwrap()]).unwrap();
        fs::write(&path, b"agent edit").unwrap();
        assert!(decide(project, "a.txt", Decision::Revert).is_err());
        finish_agent_files(project, &files.paths, true).unwrap();
        assert!(preview(project, "a.txt").unwrap().contains("before"));
        fs::write(&path, b"external edit").unwrap();
        assert!(decide(project, "a.txt", Decision::Revert).is_err());
        fs::write(&path, b"agent edit").unwrap();
        decide(project, "a.txt", Decision::Revert).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"before");
    }

    #[test]
    #[cfg(windows)]
    fn a_file_a_command_changed_can_be_edited_again() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let path = project.join("a.txt");
        fs::write(&path, b"before").unwrap();
        let name = path.to_str().unwrap();
        let files = capture_agent_files(project, &[name]).unwrap();
        fs::write(&path, b"agent edit").unwrap();
        finish_agent_files(project, &files.paths, true).unwrap();
        // A command, such as sed or a copy from a backup, changes the file in between.
        fs::write(&path, b"command edit").unwrap();
        let again = capture_agent_files(project, &[name]).unwrap();
        assert_eq!(again.changed_outside, ["a.txt"]);
        fs::write(&path, b"second agent edit").unwrap();
        finish_agent_files(project, &again.paths, true).unwrap();
        // The review still starts from before the first edit.
        assert!(preview(project, "a.txt").unwrap().contains("before"));
        decide(project, "a.txt", Decision::Revert).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"before");
    }

    #[test]
    #[cfg(windows)]
    fn auto_approval_takes_edits_changed_since_but_not_stale_proposals() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let edited = project.join("a.txt");
        fs::write(&edited, b"before").unwrap();
        let files = capture_agent_files(project, &[edited.to_str().unwrap()]).unwrap();
        fs::write(&edited, b"agent edit").unwrap();
        finish_agent_files(project, &files.paths, true).unwrap();
        // The agent's own formatter changes the file after its edit.
        fs::write(&edited, b"formatted").unwrap();
        // An edit whose call was cut short stays unverified.
        let cut = project.join("c.txt");
        fs::write(&cut, b"before").unwrap();
        let files = capture_agent_files(project, &[cut.to_str().unwrap()]).unwrap();
        fs::write(&cut, b"half").unwrap();
        finish_agent_files(project, &files.paths, false).unwrap();
        // A proposal, after which the user edits its file.
        fs::write(project.join("b.txt"), "one\n").unwrap();
        let base = snapshot(project, "b.txt").unwrap();
        propose_batch(project, &[("b.txt", "two\n", Some(base.as_str()))]).unwrap();
        fs::write(project.join("b.txt"), "mine\n").unwrap();
        let statuses: Vec<_> = pending_files(project)
            .unwrap()
            .into_iter()
            .map(|file| (file.path, file.status))
            .collect();
        assert_eq!(
            statuses,
            [
                ("b.txt".to_owned(), "conflict"),
                ("a.txt".to_owned(), "conflict"),
                ("c.txt".to_owned(), "conflict"),
            ]
        );
        let results = approve_agent_changes(project).unwrap();
        assert_eq!(results, ["Approved: a.txt", "Approved: c.txt"]);
        assert_eq!(fs::read(&edited).unwrap(), b"formatted");
        assert_eq!(fs::read(&cut).unwrap(), b"half");
        let left: Vec<_> = pending_files(project)
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .collect();
        assert_eq!(left, ["b.txt"]);
        assert_eq!(fs::read_to_string(project.join("b.txt")).unwrap(), "mine\n");
    }

    #[test]
    fn live_edits_are_atomic_exact_and_reversible() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let path = project.join("app.txt");
        let original = "älpha\r\nbeta\ngamma\r\nend";
        fs::write(&path, original).unwrap();
        let failed = edit(project, "app.txt", &[("älpha", "A"), ("missing", "x")]);
        assert!(failed.unwrap_err().contains("No changes applied"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(pending_files(project).unwrap().is_empty());

        let edits = [("älpha\nbeta", "A\nbeta"), ("gamma", "G")];
        let result = edit(project, "app.txt", &edits).unwrap();
        assert_eq!(result["changed"], true);
        let edited = fs::read_to_string(&path).unwrap();
        assert_eq!(edited, "A\r\nbeta\nG\r\nend");
        edit(project, "app.txt", &[("end", "END")]).unwrap();
        assert!(preview(project, "app.txt").unwrap().contains("-end"));
        decide(project, "app.txt", Decision::Revert).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        write(project, "new/deep.txt", "text\n").unwrap();
        decide(project, "new/deep.txt", Decision::Revert).unwrap();
        assert!(!project.join("new/deep.txt").exists());

        edit(project, "app.txt", &[("end", "END")]).unwrap();
        fs::write(&path, "user edit").unwrap();
        assert!(edit(project, "app.txt", &[("user", "x")]).is_err());
        assert!(decide(project, "app.txt", Decision::Revert).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "user edit");
        assert!(write(project, "../outside.txt", "x").is_err());
        assert!(write(project, ".env", "x").is_err());
    }

    #[test]
    fn a_file_put_back_keeps_its_read_only_mark() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let path = project.join("kept.txt");
        let put_back = |mode| replace(project, "kept.txt", &path, Some(b"text"), mode, "missing");
        put_back(Some(0o444)).unwrap();
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        // The file is there now, so another try is refused and leaves no draft behind.
        assert!(put_back(Some(0o644)).is_err());
        assert_eq!(fs::read_dir(project).unwrap().count(), 1);
    }

    #[test]
    fn batches_are_atomic_and_preserve_live_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        fs::write(project.join("a.txt"), b"before\r\n").unwrap();
        fs::write(project.join("b.txt"), b"original").unwrap();
        let a = snapshot(project, "a.txt").unwrap();
        let b = snapshot(project, "b.txt").unwrap();
        let proposed = [
            ("a.txt", "after\n", Some(a.as_str())),
            ("b.txt", "next", Some(b.as_str())),
        ];
        fs::write(project.join("b.txt"), b"external").unwrap();
        assert!(propose_batch(project, &proposed).is_err());
        assert!(!pending(project).unwrap().contains("a.txt"));
        fs::write(project.join("b.txt"), b"original").unwrap();
        propose_batch(project, &proposed).unwrap();
        assert_eq!(fs::read(project.join("a.txt")).unwrap(), b"before\r\n");
        assert_eq!(fs::read(project.join("b.txt")).unwrap(), b"original");
        decide(project, "a.txt", Decision::Approve).unwrap();
        decide(project, "b.txt", Decision::Revert).unwrap();
        assert_eq!(fs::read(project.join("a.txt")).unwrap(), b"after\r\n");
        assert_eq!(fs::read(project.join("b.txt")).unwrap(), b"original");
    }
}
