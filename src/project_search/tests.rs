// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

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

#[test]
fn large_code_is_read_and_large_data_is_outlined() {
    let root = tempfile::tempdir().unwrap();
    let filler = "// filler\n".repeat(60_000);
    assert!(filler.len() as u64 > MAX_TEXT_SIZE);
    fs::write(
        root.path().join("world.cs"),
        format!("class World {{\n{filler}void Tick() {{}}\n}}\n"),
    )
    .unwrap();
    let points = "12345,".repeat(100_000);
    let mesh = format!(r#"{{"Name":"Anvil","Points":[{points}0]}}"#);
    fs::write(root.path().join("mesh.json"), mesh).unwrap();
    // Written in Windows-1252.
    fs::write(root.path().join("old.cs"), b"class Old { /* \xe4 */ }").unwrap();
    let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(index.skipped, ["mesh.json"]);
    assert!(index.whole);
    for word in ["Tick", "Old", "Anvil"] {
        assert_eq!(best_files(&index.db, word, 5).unwrap().len(), 1, "{word}");
    }
    assert!(best_files(&index.db, "Anvil", 5).unwrap()[0].outline);
    assert!(best_files(&index.db, "12345", 5).unwrap().is_empty());
    let found = search(root.path(), "Anvil", &AtomicBool::new(false)).unwrap();
    assert!(found.contains("mesh.json (outline)"), "{found}");
}

#[test]
fn every_file_is_listed_and_text_of_any_kind_is_read() {
    let root = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let write = |name: &str, bytes: &[u8]| fs::write(root.path().join(name), bytes).unwrap();
    write("glow.fx", b"float4 unique_glow() {}");
    write("Makefile", b"unique_make:");
    let wide: Vec<u8> = "\u{feff}unique_wide"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    write("wide.sln", &wide);
    write("logo.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR unique_image");
    write("server.pem", b"unique_secret");
    write(
        "deploy",
        b"-----BEGIN OPENSSH PRIVATE KEY-----\nunique_key\n",
    );
    // server.pem is not even listed.
    let index = sync(root.path(), &cancel).unwrap();
    assert_eq!((index.files, index.skipped.len()), (5, 0));
    let found = |query: &str| search(root.path(), query, &cancel).unwrap();
    assert!(found("unique_glow").contains("glow.fx"));
    assert!(found("unique_make").contains("Makefile"));
    assert!(found("unique_wide").contains("wide.sln"));
    for hidden in ["unique_image", "unique_secret", "unique_key"] {
        assert_eq!(found(hidden), "No indexed source matches.");
    }
    assert_eq!(sync(root.path(), &cancel).unwrap().updated, 0);
    // An image replaced by text is read.
    write("logo.png", b"unique_image as text");
    assert!(found("unique_image").contains("logo.png"));
}

#[test]
fn what_git_ignores_is_left_out() {
    let root = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        ".gitignore",
        "# exports\n/export/\n*.tmp.php\nsnapshots/**/*.html\n!keep.tmp.php\n",
    );
    write("site/.gitignore", "Generated/\n");
    write("main.php", "<?php function unique_kept() {}");
    write("keep.tmp.php", "<?php function unique_kept() {}");
    write("draft.tmp.php", "<?php function unique_left() {}");
    write("export/page.html", "unique_left");
    write("site/export/page.html", "unique_kept");
    write("site/generated/page.html", "unique_left");
    write("snapshots/a/b/page.html", "unique_left");
    write("snapshots/a/b/notes.md", "unique_kept");
    let mut files = Vec::new();
    walk(root.path(), &AtomicBool::new(false), &mut |path, _| {
        files.push(path);
        Ok(true)
    })
    .unwrap();
    files.sort();
    assert_eq!(
        files,
        [
            ".gitignore",
            "keep.tmp.php",
            "main.php",
            "site/.gitignore",
            "site/export/page.html",
            "snapshots/a/b/notes.md"
        ]
    );
}

#[test]
fn changes_made_by_anyone_are_seen_by_the_next_query() {
    let root = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let file = root.path().join("main.rs");
    fs::write(&file, "fn first_name() {}").unwrap();
    fs::write(root.path().join("other.rs"), "fn other_name() {}").unwrap();
    assert_eq!(sync(root.path(), &cancel).unwrap().updated, 2);
    assert_eq!(sync(root.path(), &cancel).unwrap().updated, 0);
    fs::write(&file, "fn second_name() {}").unwrap();
    fs::remove_file(root.path().join("other.rs")).unwrap();
    let found = |query| search(root.path(), query, &cancel).unwrap();
    assert!(found("second_name").contains("main.rs"));
    assert!(!found("first_name").contains("main.rs"));
    assert!(!found("other_name").contains("other.rs"));
}

/// A project of files with their text, by relative path.
pub(crate) fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    root
}

/// Make a folder a Git repository that tracks these paths.
pub(crate) fn track(root: &Path, paths: &[&str]) {
    for args in [&["init", "-q"][..], &[&["add", "-f", "--"], paths].concat()] {
        let command = [&["-c", "core.autocrlf=false"], args].concat();
        assert!(crate::review::ask(root, &command).is_some(), "{args:?}");
    }
}

#[test]
fn what_git_tracks_is_read_although_an_ignore_rule_names_it() {
    let root = project(&[
        (".gitignore", "[Dd]ebug/\n*.local.cs\n"),
        ("src/Sinks/Debug/DebugSink.cs", "class DebugSink { }"),
        ("src/Sinks/Debug/Notes.cs", "class Notes { }"),
        ("src/Debug/Build.cs", "class Build { }"),
        ("src/Set.local.cs", "class Set { }"),
        ("src/Other.local.cs", "class Other { }"),
    ]);
    track(
        root.path(),
        &["src/Sinks/Debug/DebugSink.cs", "src/Set.local.cs"],
    );
    let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
    let mut found: Vec<String> = index
        .db
        .prepare("SELECT path FROM source_files WHERE path LIKE 'src/%' ORDER BY path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    found.dedup();
    assert_eq!(found, ["src/Set.local.cs", "src/Sinks/Debug/DebugSink.cs"]);
}

#[test]
fn scratch_never_takes_room_from_the_project_whatever_its_folder_is_called() {
    let cancel = AtomicBool::new(false);
    let limits = Limits {
        data: 400,
        scratch: 150,
        ..LIMITS
    };
    let filler = "x".repeat(97);
    for name in [".tmp", "Scratch", "_temp2"] {
        let root = project(&[
            ("app/Till.cs", "class Till { void Open() {} }"),
            ("lists/names.json", &format!("\"{filler}\"")),
            ("lists/prices.json", &format!("\"{filler}\"")),
        ]);
        track(root.path(), &["app", "lists"]);
        for at in 0..9 {
            let path = root.path().join(name).join(format!("{at}.cs"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("// {filler}")).unwrap();
        }
        let index = sync_within(root.path(), &limits, &cancel).unwrap();
        let usage = &index.usage;
        assert_eq!((usage.code.files, usage.data.files), (1, 2), "{name}");
        let symbols: usize = index
            .db
            .query_row("SELECT count(*) FROM code_files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(symbols, 1, "the map holds only the project's code");
        assert_eq!((usage.data.bytes, usage.scratch.files), (198, 1), "{name}");
        assert!(usage.code.left_out.is_empty() && usage.data.left_out.is_empty());
        assert_eq!(usage.scratch.left_out.len(), 8, "{name}");
        assert_eq!(index.skipped.len(), 8, "{name}");
        // The scan reaches scratch last, so it cannot use up the limit either.
        let limits = Limits {
            entries: 9,
            ..limits
        };
        // An open database cannot be deleted on Windows.
        drop(index);
        fs::remove_file(root.path().join(".siecode/local.sqlite")).unwrap();
        let index = sync_within(root.path(), &limits, &cancel).unwrap();
        assert!(!index.whole);
        assert_eq!((index.usage.code.files, index.usage.data.files), (1, 2));
    }
}

#[test]
fn data_never_pushes_code_out_and_large_data_goes_first() {
    let root = project(&[
        ("a.json", &format!("\"{}\"", "x".repeat(300))),
        ("b.json", "\"small\""),
        ("main.rs", &format!("fn main() {{}} // {}", "x".repeat(300))),
    ]);
    let limits = Limits {
        data: 100,
        ..LIMITS
    };
    let index = sync_within(root.path(), &limits, &AtomicBool::new(false)).unwrap();
    assert_eq!(index.usage.code.files, 1);
    assert_eq!(index.usage.data.files, 1);
    assert_eq!(index.usage.data.left_out, ["a.json"]);
    // The settings read the same from the index alone, by the limits of a real project.
    let usage = usage(root.path()).unwrap();
    assert_eq!((usage.code.files, usage.data.files), (1, 1));
    assert_eq!(usage.data.left_out, ["a.json"]);
}

#[test]
fn new_code_is_the_projects_own_before_git_tracks_it() {
    let root = project(&[
        ("Tools/kept.py", "kept = 1"),
        ("Tools/new/added.py", "added = 1"),
        ("fresh.py", "fresh = 1"),
        ("server/main.py", "def unique_serve(): pass"),
        ("tmp/server.py", "def unique_serve(): pass"),
        ("templates/page.py", "page = 1"),
    ]);
    let db = memory::database(root.path()).unwrap();
    // Before Git tracks anything, all of it is the project's own.
    assert!(!Scope::read(root.path(), Some(&db)).untracked("tmp/server.py"));
    track(root.path(), &["Tools/kept.py"]);
    let scope = Scope::read(root.path(), Some(&db));
    for path in ["tools/new/added.py", "fresh.py"] {
        assert!(!scope.untracked(path) && !scope.scratch(path), "{path}");
    }
    for path in ["server/main.py", "templates/page.py"] {
        assert!(scope.untracked(path) && !scope.scratch(path), "{path}");
    }
    assert!(scope.scratch("tmp/server.py"));
    // The new folder is mapped in full. The copy in the scratch folder is found as text,
    // after the project's own.
    let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
    let found = best_files(&index.db, "unique_serve", 5).unwrap();
    let found: Vec<_> = found.iter().map(|m| (m.path.as_str(), m.scratch)).collect();
    assert_eq!(found, [("server/main.py", false), ("tmp/server.py", true)]);
    // A project may be a folder of a repository.
    let inner = Scope::read(&root.path().join("Tools"), None);
    assert!(inner.untracked("new/added.py"));
    // Git's answer is kept until its index changes. Then the folder's definitions are read.
    db.execute("UPDATE git_scope SET folders = 'tmp'", [])
        .unwrap();
    assert!(!Scope::read(root.path(), Some(&db)).scratch("tmp/server.py"));
    track(root.path(), &["tmp"]);
    let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(index.updated, 1);
    let mut found = best_files(&index.db, "unique_serve", 5).unwrap();
    found.retain(|found| found.scratch);
    assert!(found.is_empty());
}

#[test]
fn files_past_the_scan_limit_stay_until_they_are_gone_from_disk() {
    let root = project(&[
        ("a/one.rs", "fn first_name() {}"),
        ("a/two.rs", "fn second_name() {}"),
    ]);
    let cancel = AtomicBool::new(false);
    assert!(sync(root.path(), &cancel).unwrap().whole);
    // Folders are visited in either order, so new files on both sides use up the limit.
    for folder in ["0", "z"] {
        for at in 0..10 {
            let path = root.path().join(folder).join(format!("{at}.txt"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "filler").unwrap();
        }
    }
    let limits = Limits {
        entries: 8,
        ..LIMITS
    };
    let index = sync_within(root.path(), &limits, &cancel).unwrap();
    assert!(!index.whole);
    for word in ["first_name", "second_name"] {
        assert_eq!(best_files(&index.db, word, 5).unwrap().len(), 1, "{word}");
    }
    // What is out of reach is still read again when it changes, and leaves when deleted.
    fs::write(root.path().join("a/one.rs"), "fn renamed_first() {}").unwrap();
    fs::remove_file(root.path().join("a/two.rs")).unwrap();
    let index = sync_within(root.path(), &limits, &cancel).unwrap();
    let found = |word: &str| best_files(&index.db, word, 5).unwrap().len();
    assert_eq!(
        [
            found("renamed_first"),
            found("first_name"),
            found("second_name")
        ],
        [1, 0, 0]
    );
}

#[test]
fn an_index_of_an_older_version_is_replaced() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.rs"), "fn current() {}").unwrap();
    memory::database(root.path())
        .unwrap()
        .execute_batch(
            "CREATE VIRTUAL TABLE project_sources USING fts5(path UNINDEXED, body);
             INSERT INTO project_sources VALUES ('gone.rs', 'current');
             CREATE TABLE source_index_state(id INTEGER PRIMARY KEY);",
        )
        .unwrap();
    let found = search(root.path(), "current", &AtomicBool::new(false)).unwrap();
    assert!(found.contains("main.rs") && !found.contains("gone.rs"));
}
