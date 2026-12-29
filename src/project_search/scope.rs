// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Which files are the project's own, which are scratch and which the user has labelled.
use super::modified;
use crate::labels::Labels;
use crate::review;
use rusqlite::Connection;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Folders for temporary work, by their names without a dot or underscore before and a number
/// after.
const TEMPORARY: &[&str] = &[
    "tmp",
    "temp",
    "scratch",
    "sandbox",
    "playground",
    "backup",
    "backups",
    "trash",
];

/// Which top-level folders hold the project's own files. A folder where Git tracks nothing comes
/// after the others, but may be new code that was not added yet. Only where its name also says
/// that the work is temporary, or hides it, does it hold scratch, such as an agent's
/// experiments. Scratch gets a small part of the index and is only searched as text: a copy of
/// a file in it would otherwise pass for the project's own definition.
///
/// The user's labels come before all of this: a labelled file is never scratch, and an ignored
/// one is not looked at.
pub struct Scope {
    pub labels: Labels,
    /// In lowercase, as Git on Windows ignores case. None when Git does not tell, and then every
    /// folder is the project's own.
    pub(super) tracked: Option<HashSet<String>>,
    /// Files that Git tracks although a `.gitignore` names them, and the folders above them with
    /// `/`, in lowercase. A usual rule for a build's `Debug` folder also fits one with source.
    pub(super) kept: HashSet<String>,
}

impl Scope {
    /// Git is asked only after its index has changed. The answer is kept in the project's
    /// database.
    pub fn read(project: &Path, db: Option<&Connection>) -> Self {
        let mut kept = HashSet::new();
        let tracked = tracked(project, db).map(|(folders, files)| {
            for file in files.split('\0').filter(|file| !file.is_empty()) {
                kept.extend(
                    file.match_indices('/')
                        .map(|(end, _)| file[..=end].to_owned()),
                );
                kept.insert(file.to_owned());
            }
            let names = folders.split('/').filter(|name| !name.is_empty());
            names.map(str::to_owned).collect::<HashSet<_>>()
        });
        Self {
            labels: db.map(Labels::read).unwrap_or_default(),
            tracked: tracked.filter(|folders| !folders.is_empty()),
            kept,
        }
    }

    /// Whether Git tracks nothing in the top-level folder of a file, by its relative path, or of
    /// a folder, by its path and `/`.
    pub(super) fn untracked(&self, relative: &str) -> bool {
        let Some((top, _)) = relative.split_once('/') else {
            return false;
        };
        let tracked = self.tracked.as_ref();
        tracked.is_some_and(|folders| !folders.contains(&top.to_lowercase()))
    }

    pub(super) fn keeps(&self, relative: &str, folder: bool) -> bool {
        !self.kept.is_empty() && {
            let end = if folder { "/" } else { "" };
            self.kept
                .contains(&format!("{}{end}", relative.to_lowercase()))
        }
    }

    pub fn scratch(&self, relative: &str) -> bool {
        let top = relative.split('/').next().unwrap_or_default();
        let name = top
            .trim_start_matches('_')
            .trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '-' | '_'))
            .to_lowercase();
        (top.starts_with('.') || TEMPORARY.contains(&name.as_str()))
            && self.untracked(relative)
            && self.labels.of(relative).is_none()
    }
}

/// The top-level names that Git tracks, separated by `/`, and the tracked files that a
/// `.gitignore` names, separated by a zero. All in lowercase.
pub(super) fn tracked(project: &Path, db: Option<&Connection>) -> Option<(String, String)> {
    let index = fs::metadata(git_index(project)?).ok()?;
    let stamp = format!("{} {}", index.len(), modified(&index));
    let known = db.and_then(|db| {
        db.query_row(
            "SELECT folders, kept FROM git_scope WHERE stamp = ?1",
            [&stamp],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
    });
    if known.is_some() {
        return known;
    }
    let listed = review::ask(project, &["ls-files", "-z"])?.to_lowercase();
    // A submodule is listed only as its folder, so names without a folder count too.
    let folders: BTreeSet<&str> = listed
        .split('\0')
        .filter_map(|path| path.split('/').next())
        .filter(|name| !name.is_empty())
        .collect();
    let folders = folders.into_iter().collect::<Vec<_>>().join("/");
    let kept = ["ls-files", "-ci", "--exclude-standard", "-z"];
    let kept = review::ask(project, &kept)?.to_lowercase();
    if let Some(db) = db {
        // Without this the next question asks Git again.
        let _ = db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS git_scope(id INTEGER PRIMARY KEY,
                    stamp TEXT NOT NULL, folders TEXT NOT NULL, kept TEXT NOT NULL)",
            )
            .and_then(|()| {
                db.execute(
                    "INSERT OR REPLACE INTO git_scope VALUES (1, ?1, ?2, ?3)",
                    [&stamp, &folders, &kept],
                )
            });
    }
    Some((folders, kept))
}

/// Git's own index of the repository that the project is, or is a folder of. In a worktree
/// `.git` is a file that names the folder.
fn git_index(project: &Path) -> Option<PathBuf> {
    let git = project
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|git| git.exists())?;
    if git.is_dir() {
        return Some(git.join("index"));
    }
    let text = fs::read_to_string(&git).ok()?;
    let folder = text.trim().strip_prefix("gitdir:")?.trim();
    Some(git.parent()?.join(folder).join("index"))
}
