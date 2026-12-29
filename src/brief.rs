// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What an agent is told right after its conversation was compacted, when its summary may have
//! lost where the work stands: the files that are changed and not committed, what the edit
//! check warned of and still holds, and the last command that failed and has not succeeded
//! since. Everything is looked up again at that moment, so nothing in it is out of date or
//! only claimed.

use crate::edit_check::{self, command};
use crate::{friction, memory, project_search, review, short_text};
use rusqlite::params;
use std::fmt::Write as _;
use std::path::Path;

/// Changed files that are named, the latest first.
const MAX_CHANGED: usize = 12;

/// Keep how a command ended, unless it only reads: a failure until the same work succeeds in
/// the same session. `output` is what it printed, or the error.
pub fn ended(project: &Path, session: &str, asked: &str, failed: bool, output: &str) {
    if command::only_reads(asked) || !project.join(".siecode/local.sqlite").is_file() {
        return;
    }
    let work = command::work(asked);
    // The end of a pipe such as `cargo test | tail` hides that the command failed.
    let Some(error) = friction::diagnosed(output, failed) else {
        let _ = succeeded(project, session, &work);
        return;
    };
    let _ = memory::database(project).and_then(|db| {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS failed_commands(session TEXT PRIMARY KEY,
                command TEXT NOT NULL, work TEXT NOT NULL, error TEXT NOT NULL,
                time TEXT NOT NULL DEFAULT (datetime('now', 'localtime')))",
        )
        .and_then(|()| {
            db.execute(
                "INSERT OR REPLACE INTO failed_commands(session, command, work, error)
                 VALUES (?1, ?2, ?3, ?4)",
                params![session, short_text(asked, 200), work.join("\n"), error],
            )
        })
        .map_err(|error| error.to_string())
    });
}

/// Forget the failure of a session once a command does all of the same work.
fn succeeded(project: &Path, session: &str, work: &[String]) -> Option<()> {
    let db = memory::database(project).ok()?;
    let sql = "SELECT work FROM failed_commands WHERE session = ?1";
    let failed: String = db.query_row(sql, [session], |row| row.get(0)).ok()?;
    if failed.lines().all(|part| work.iter().any(|w| w == part)) {
        let sql = "DELETE FROM failed_commands WHERE session = ?1";
        db.execute(sql, [session]).ok()?;
    }
    Some(())
}

/// The brief, or nothing when there is nothing to tell.
pub fn tell(project: &Path, session: &str) -> Option<String> {
    let mut text = String::new();
    let changed = changed(project);
    if !changed.is_empty() {
        let shown = &changed[..changed.len().min(MAX_CHANGED)];
        let _ = write!(
            text,
            "Changed and not committed, latest first ({}): {}",
            changed.len(),
            shown.join(", ")
        );
        if changed.len() > shown.len() {
            let _ = write!(text, " and {} more", changed.len() - shown.len());
        }
        text.push('\n');
    }
    if project.join(".siecode/local.sqlite").is_file() {
        for row in edit_check::still_left(project) {
            let _ = writeln!(text, "Still named after an edit removed it: {row}");
        }
        if let Some((command, error, time)) = failure(project, session) {
            let _ = writeln!(
                text,
                "Last failed command, not successful since ({time}): {command}\n  {error}"
            );
        }
    }
    (!text.is_empty())
        .then(|| format!("SIECode checked where the work stands after this compaction:\n{text}"))
}

/// The project's files that Git calls changed or new, the latest first. Temporary work can be
/// thousands of files, which would hide them, so Git does not look into it.
fn changed(project: &Path) -> Vec<String> {
    // Asking must not make a memory for a project that has none.
    let db = project.join(".siecode/local.sqlite").is_file();
    let db = db.then(|| memory::database(project).ok()).flatten();
    let scope = project_search::Scope::read(project, db.as_ref());
    let folders = std::fs::read_dir(project).into_iter().flatten().flatten();
    let aside = folders
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name == ".siecode" || scope.scratch(&format!("{name}/")))
        .map(|name| format!(":(exclude,literal){name}"));
    let output = review::git(project).and_then(|mut git| {
        git.args(["status", "--porcelain", "-z", "--untracked-files=all"])
            .args(["--", "."])
            .args(aside)
            .output()
            .map_err(|error| error.to_string())
    });
    let Some(output) = output.ok().filter(|output| output.status.success()) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut parts = text.split('\0').filter(|part| part.len() > 3);
    let mut found = Vec::new();
    while let Some(part) = parts.next() {
        let (state, path) = part.split_at(3);
        // What it was called before follows a renamed file.
        if state.contains(['R', 'C']) {
            parts.next();
        }
        let time = std::fs::metadata(project.join(path))
            .and_then(|info| info.modified())
            .ok();
        let gone = if state.contains('D') {
            " (deleted)"
        } else {
            ""
        };
        found.push((std::cmp::Reverse(time), format!("{path}{gone}")));
    }
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// The command that failed last in a session, how it failed and when.
fn failure(project: &Path, session: &str) -> Option<(String, String, String)> {
    let db = memory::database(project).ok()?;
    db.query_row(
        "SELECT command, error, strftime('%H:%M', time) FROM failed_commands
         WHERE session = ?1 AND time > datetime('now', 'localtime', '-1 day')",
        [session],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_failure_is_kept_until_the_same_work_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let failed = |session| failure(root, session).map(|(command, error, _)| (command, error));
        ended(
            root,
            "s",
            "cargo test --locked",
            true,
            "Exit code 101\nerror: no",
        );
        // A project without an index stays without.
        assert!(!root.join(".siecode").exists());
        project_search::sync(root, &AtomicBool::new(false)).unwrap();
        ended(
            root,
            "s",
            "cd app && cargo test --locked",
            true,
            "Exit code 101\nerror: no such name",
        );
        let kept = Some((
            "cd app && cargo test --locked".to_owned(),
            "error: no such name".to_owned(),
        ));
        assert_eq!(failed("s"), kept);
        assert_eq!(failed("other"), None);
        // Other work, a search that found nothing and another session change nothing.
        ended(root, "s", "cargo fmt", false, "");
        ended(root, "s", "rg missing src", true, "Exit code 1");
        ended(root, "other", "cargo test", false, "ok");
        assert_eq!(failed("s"), kept);
        // The pipe ends well although the tests did not.
        let output = "running 3 tests\ntest result: FAILED. 2 passed; 1 failed";
        ended(root, "s", "cargo test one 2>&1 | tail -5", false, output);
        assert_eq!(failed("s").unwrap().0, "cargo test one 2>&1 | tail -5");
        let output = "test result: ok. 3 passed; 0 failed; 0 errors";
        ended(
            root,
            "s",
            "cargo fmt; cargo test 2>&1 | tail -5",
            false,
            output,
        );
        assert_eq!(failed("s"), None);
    }

    #[test]
    fn the_brief_holds_only_what_is_true_when_it_is_told() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert_eq!(tell(root, "s"), None);
        let rain = "class Rain\n{\n    int _drops;\n    int _wind;\n}\n";
        let checks = "class Checks\n{\n    void Run(Rain r) { Field(r, \"_drops\"); Field(r, \"_wind\"); }\n}\n";
        for (path, text) in [("Rain.cs", rain), ("Checks.cs", checks), ("Old.cs", "")] {
            fs::write(root.join(path), text).unwrap();
        }
        project_search::tests::track(root, &["Rain.cs", "Checks.cs", "Old.cs"]);
        project_search::sync(root, &AtomicBool::new(false)).unwrap();
        // New work counts, but trials do not, nor does what SIECode keeps.
        for path in [".tmp/old/try.py", "scratch/try.py", "new/part.cs"] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "").unwrap();
        }
        let before = tell(root, "s").unwrap();
        assert!(before.contains("new/part.cs"), "{before}");
        assert!(!before.contains("try.py"), "{before}");
        assert!(!before.contains(".siecode"), "{before}");
        assert!(!before.contains("Still named"), "{before}");
        // An edit removes two fields that a string still names, and then one string goes.
        fs::write(root.join("Rain.cs"), "class Rain\n{\n}\n").unwrap();
        let after = "class Rain\n{\n}\n";
        let notice = edit_check::after_edit(root, "Edit", "Rain.cs", rain, after).unwrap();
        assert!(notice.contains("_wind is no longer defined"), "{notice}");
        fs::write(root.join("Checks.cs"), checks.replace("\"_wind\"", "\"x\"")).unwrap();
        fs::remove_file(root.join("Old.cs")).unwrap();
        ended(
            root,
            "s",
            "dotnet build",
            true,
            "Exit code 1\nRain.cs(1,1): error CS1002: ; expected",
        );
        let brief = tell(root, "s").unwrap();
        assert!(
            brief.contains(
                "Still named after an edit removed it: _drops, once in Rain.cs: Checks.cs:3 in a string"
            ),
            "{brief}"
        );
        assert!(!brief.contains("_wind,"), "{brief}");
        assert!(
            brief.contains("): dotnet build\n  Rain.cs(1,1): error CS1002: ; expected\n"),
            "{brief}"
        );
        assert!(brief.lines().count() <= 10, "{brief}");
        // The field is back, so nothing is left behind.
        fs::write(root.join("Rain.cs"), rain).unwrap();
        ended(root, "s", "dotnet build", false, "0 Error(s)");
        let brief = tell(root, "s").unwrap_or_default();
        assert!(
            !brief.contains("Still named") && !brief.contains("dotnet"),
            "{brief}"
        );
    }
}
