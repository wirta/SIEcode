use crate::{file_review, memory};
use rusqlite::{Connection, TransactionBehavior, params};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FILES: usize = 12_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_SOURCE_SIZE: u64 = 512 * 1024;
const EXTENSIONS: &[&str] = &[
    "rs", "go", "py", "js", "mjs", "cjs", "jsx", "ts", "tsx", "html", "htm", "css", "scss", "json",
    "jsonc", "toml", "yaml", "yml", "xml", "md", "txt", "c", "h", "cpp", "hpp", "cs", "java",
    "sql", "sh", "ps1", "bat",
];

/// Visit project text files by relative path until `visit` returns false.
pub fn walk(
    project: &Path,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(String) -> Result<bool, String>,
) -> Result<(), String> {
    let mut dirs = vec![project.to_owned()];
    let mut entries = 0;
    while let Some(dir) = dirs.pop() {
        let listing = match fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(err) if dir == project => return Err(error(err)),
            Err(_) => continue,
        };
        for entry in listing.flatten() {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            if entries >= MAX_ENTRIES {
                return Ok(());
            }
            entries += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let path = entry.path();
            if !file_review::allowed_component(name, kind.is_file()) {
                continue;
            }
            if kind.is_dir() {
                if memory::ensure_contained(project, &path).is_ok() {
                    dirs.push(path);
                }
                continue;
            }
            if !kind.is_file() || !is_source(&path) {
                continue;
            }
            let relative = path
                .strip_prefix(project)
                .map_err(error)?
                .to_string_lossy()
                .replace('\\', "/");
            if !visit(relative)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn is_source(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

pub fn rebuild(project: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let mut db = open(project)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    tx.execute("DELETE FROM project_sources", [])
        .map_err(error)?;
    let mut files = 0;
    let mut bytes = 0;
    {
        let mut insert = tx
            .prepare("INSERT INTO project_sources(path, body) VALUES (?1, ?2)")
            .map_err(error)?;
        walk(project, cancel, &mut |relative| {
            let Ok(body) = file_review::read_project_text(project, &relative) else {
                return Ok(true);
            };
            if body.len() as u64 > MAX_SOURCE_SIZE {
                return Ok(true);
            }
            if files >= MAX_FILES || bytes + body.len() > MAX_BYTES {
                return Ok(false);
            }
            insert.execute(params![relative, body]).map_err(error)?;
            files += 1;
            bytes += body.len();
            Ok(true)
        })?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO source_index_state(id) VALUES (1)",
        [],
    )
    .map_err(error)?;
    tx.commit().map_err(error)?;
    Ok(format!(
        "Indexed {files} UTF-8 source files ({} KiB).",
        bytes / 1024
    ))
}

pub fn search(project: &Path, query: &str, cancel: &AtomicBool) -> Result<String, String> {
    let terms = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|text| !text.is_empty())
        .take(12)
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if terms.is_empty() || query.len() > 256 {
        return Err("Use a source query of 1–256 bytes".into());
    }
    let db = open(project)?;
    let indexed: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM source_index_state)",
            [],
            |row| row.get(0),
        )
        .map_err(error)?;
    if !indexed {
        rebuild(project, cancel)?;
    }
    let mut statement = db
        .prepare(
            "SELECT path, snippet(project_sources, 1, '[', ']', ' … ', 18)
         FROM project_sources WHERE project_sources MATCH ?1
         ORDER BY bm25(project_sources) LIMIT 20",
        )
        .map_err(error)?;
    let mut rows = statement.query([terms]).map_err(error)?;
    let mut result = String::new();
    while let Some(row) = rows.next().map_err(error)? {
        if cancel.load(Ordering::Acquire) {
            return Err("Source search cancelled".into());
        }
        let path: String = row.get(0).map_err(error)?;
        let excerpt: String = row.get(1).map_err(error)?;
        let excerpt: String = excerpt.chars().take(360).collect();
        let _ = writeln!(result, "{path}\n{excerpt}\n");
    }
    if result.is_empty() {
        Ok("No indexed source matches.".into())
    } else {
        Ok(format!(
            "Indexed project excerpts. Read the current file before editing.\n\n{result}"
        ))
    }
}

pub fn refresh_file(project: &Path, name: &str) -> Result<(), String> {
    let path = project.join(".siecode/local.sqlite");
    if !path.try_exists().map_err(error)? {
        return Ok(());
    }
    let mut db = open(project)?;
    let indexed: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM source_index_state)",
            [],
            |row| row.get(0),
        )
        .map_err(error)?;
    if !indexed {
        return Ok(());
    }
    let body = if is_source(Path::new(name)) {
        file_review::read_project_text(project, name)
            .ok()
            .filter(|body| body.len() as u64 <= MAX_SOURCE_SIZE)
    } else {
        None
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    tx.execute("DELETE FROM project_sources WHERE path = ?1", [name])
        .map_err(error)?;
    if let Some(body) = body {
        tx.execute(
            "INSERT INTO project_sources(path, body) VALUES (?1, ?2)",
            params![name, body],
        )
        .map_err(error)?;
    }
    tx.commit().map_err(error)
}

fn open(project: &Path) -> Result<Connection, String> {
    let db = memory::database(project)?;
    db.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS project_sources USING fts5(path UNINDEXED, body);
         CREATE TABLE IF NOT EXISTS source_index_state(id INTEGER PRIMARY KEY CHECK(id=1));",
    )
    .map_err(error)?;
    Ok(db)
}

fn error(message: impl std::fmt::Display) -> String {
    format!("Project source index: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_indexes_regular_source_without_include_secrets() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("main.rs"), "fn unique_feature() {}").unwrap();
        fs::write(
            root.path().join("credentials.json"),
            r#"{"unique_feature":"excluded"}"#,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let result = search(root.path(), "unique_feature", &cancel).unwrap();
        assert!(result.contains("main.rs"), "{result}");
        assert!(!result.contains("credentials.json"), "{result}");
    }
}
