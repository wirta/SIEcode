// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use super::definitions::parameters;
use super::places::{EXCERPT, Position, position};
use super::*;
use crate::hook::answer;
use serde_json::{Value, json};
use std::fs;

const RENDERER: &str = "class Renderer\n{\n    private int _rippleVertices;\n    public void Rain(float time, int wind) { _rippleVertices = wind; }\n    public void Draw() { Rain(1, 2); }\n}\n";
const CHECKS: &str = "class Checks\n{\n    void Run(Renderer renderer)\n    {\n        var count = Field<int>(renderer, \"_rippleVertices\");\n        Call(renderer, \"Rain\", 1f, 2);\n        Log(\"Rain falls on _rippleVertices\");\n    }\n}\n";

/// A project with an index, as SIECode keeps it, and the edited file's text before.
pub(super) fn indexed(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    project_search::sync(root.path(), &AtomicBool::new(false)).unwrap();
    root
}

/// The notice after an edit of one file.
fn edited(root: &Path, path: &str, before: &str, after: &str) -> Option<String> {
    let file = Changed {
        path: path.to_owned(),
        before: before.to_owned(),
        after: after.to_owned(),
    };
    after_edit(root, "Edit", &[file])
}

fn edit(root: &Path, path: &str, old: &str, new: &str) -> (String, String) {
    let before = fs::read_to_string(root.join(path)).unwrap();
    let after = before.replacen(old, new, 1);
    assert_ne!(before, after, "the edit must change {path}");
    fs::write(root.join(path), &after).unwrap();
    (before, after)
}

#[test]
fn archives_and_scratch_neither_warn_nor_are_warned_about() {
    let field = "    private int _rippleVertices;\n";
    let root = indexed(&[
        ("Renderer.cs", RENDERER),
        ("Old/Checks.cs", CHECKS),
        ("Old/Renderer.cs", RENDERER),
        ("tmp/Checks.cs", CHECKS),
    ]);
    let root = root.path();
    project_search::tests::track(root, &["Renderer.cs", "Old"]);
    let notice = |path: &str| {
        let (before, after) = edit(root, path, field, "");
        let notice = edited(root, path, &before, &after);
        fs::write(root.join(path), before).unwrap();
        notice
    };
    assert!(notice("Renderer.cs").unwrap().contains("Old/Checks.cs"));
    crate::labels::set(root, "Old/", Some(crate::labels::Label::Archive)).unwrap();
    assert_eq!(notice("Renderer.cs"), None);
    assert_eq!(notice("Old/Renderer.cs"), None);
    // A trial copy that loses a field says nothing about the project's own.
    crate::labels::set(root, "Old/", None).unwrap();
    fs::write(root.join("tmp/Renderer.cs"), RENDERER).unwrap();
    assert_eq!(notice("tmp/Renderer.cs"), None);
}

#[test]
fn a_removed_field_still_named_by_reflection_is_reported() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    let (before, after) = edit(
        root.path(),
        "Renderer.cs",
        "    private int _rippleVertices;\n",
        "",
    );
    let notice = edited(root.path(), "Renderer.cs", &before, &after).unwrap();
    assert!(
        notice.contains("_rippleVertices is no longer defined in Renderer.cs:"),
        "{notice}"
    );
    assert!(
        notice.contains(
            "Checks.cs:5 in a string: var count = Field<int>(renderer, \"_rippleVertices\");"
        ),
        "{notice}"
    );
    // The rest of the edited file still assigns it. The compiler names that, so it is
    // counted after what no compiler checks.
    assert!(
        notice.contains(
            "\"_rippleVertices\");\n  and 1 code reference in 1 file, which the compiler checks\n"
        ),
        "{notice}"
    );
    assert!(!notice.contains("Renderer.cs:3"), "{notice}");
    // A sentence that mentions the name is not a binding.
    assert!(!notice.contains("Checks.cs:7"), "{notice}");
    assert!(notice.contains("no compiler checks"), "{notice}");
}

#[test]
fn code_that_a_compiler_checks_is_counted_and_alone_says_nothing() {
    let lib = "class Lib\n{\n    public static int Twice(int x) => x * 2;\n}\n";
    let app = "class App\n{\n    int Run() => Lib.Twice(2) + Lib.Twice(3);\n    int Again() => Lib.Twice(4);\n}\n";
    let root = indexed(&[("Game/Lib.cs", lib), ("Game/App.cs", app)]);
    let method = "    public static int Twice(int x) => x * 2;\n";
    let (before, after) = edit(root.path(), "Game/Lib.cs", method, "");
    // The next build names every call.
    assert_eq!(edited(root.path(), "Game/Lib.cs", &before, &after), None);
    // Beside a call by name, the calls in code are counted.
    fs::create_dir(root.path().join("Tools")).unwrap();
    fs::write(
        root.path().join("Tools/Checks.cs"),
        "class Checks { void Run() { Call(typeof(Lib), \"Twice\", 2); } }\n",
    )
    .unwrap();
    let notice = edited(root.path(), "Game/Lib.cs", &before, &after).unwrap();
    assert!(
        notice.contains("Twice is no longer defined in Game/Lib.cs:\n  Tools/Checks.cs:1 in a string: class Checks { void Run() { Call(typeof(Lib), \"Twice\", 2); } }\n  and 2 code references in 1 file, which the compiler checks\n"),
        "{notice}"
    );
    // Python is not compiled, so its code is listed, and so is JavaScript that names a
    // TypeScript definition.
    assert!(!compiled("tools/run.py", "tools/lib.py"));
    assert!(compiled("ui/app.tsx", "ui/state.ts") && !compiled("ui/app.js", "ui/state.ts"));
    assert!(!compiled("src/main.rs", "Game/Lib.cs"));
}

#[test]
fn changed_parameters_report_only_strings_that_name_the_function() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    let (before, after) = edit(
        root.path(),
        "Renderer.cs",
        "Rain(float time, int wind)",
        "Rain(float time)",
    );
    let notice = edited(root.path(), "Renderer.cs", &before, &after).unwrap();
    assert!(
        notice.contains("Rain has other parameters in Renderer.cs:"),
        "{notice}"
    );
    assert!(notice.contains("Checks.cs:6 in a string:"), "{notice}");
    // The call in code is the compiler's to check.
    assert!(!notice.contains("Renderer.cs:5"), "{notice}");
    assert!(!notice.contains("_rippleVertices"), "{notice}");
}

#[test]
fn a_call_by_name_that_the_same_change_rewrote_is_the_agents_own_update() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    // One change drops a parameter and updates the call by name, as one Codex patch can.
    let (before, after) = edit(
        root.path(),
        "Renderer.cs",
        "Rain(float time, int wind)",
        "Rain(int wind)",
    );
    let checks = edit(root.path(), "Checks.cs", "\"Rain\", 1f, 2", "\"Rain\", 2");
    let changed = |path: &str, (before, after): &(String, String)| Changed {
        path: path.to_owned(),
        before: before.clone(),
        after: after.clone(),
    };
    let both = [
        changed("Renderer.cs", &(before.clone(), after.clone())),
        changed("Checks.cs", &checks),
    ];
    assert_eq!(after_edit(root.path(), "Edit", &both), None);
    // Edited one file at a time, as Claude Code edits, the call is still reported.
    let notice = edited(root.path(), "Renderer.cs", &before, &after).unwrap();
    assert!(notice.contains("Checks.cs:6 in a string:"), "{notice}");
    // A removed name stays reported where the change left it written.
    let renderer = edit(
        root.path(),
        "Renderer.cs",
        "    private int _rippleVertices;\n",
        "",
    );
    let checks = edit(root.path(), "Checks.cs", "var count", "var vertices");
    let both = [
        changed("Renderer.cs", &renderer),
        changed("Checks.cs", &checks),
    ];
    let notice = after_edit(root.path(), "Edit", &both).unwrap();
    assert!(notice.contains("Checks.cs:5 in a string:"), "{notice}");
}

#[test]
fn a_later_line_of_a_signature_and_a_new_overload_count_but_a_body_edit_is_quiet() {
    let lib = "class Lib\n{\n    public static bool Check(\n        string path,\n        int depth)\n    {\n        return true;\n    }\n}\n";
    let calls = "class Calls\n{\n    void Run() { var m = typeof(Lib).GetMethod(\"Check\"); }\n}\n";
    let root = indexed(&[("Lib.cs", lib), ("Calls.cs", calls)]);
    // A body edit reaches no header and takes no name away, so the text after it is
    // never parsed.
    let body = lib.replace("return true;", "return depth > 0;");
    assert_eq!(edited(root.path(), "Lib.cs", lib, &body), None);
    // Only the last line of the signature changes.
    let later = lib.replace("int depth)", "long depth)");
    let notice = edited(root.path(), "Lib.cs", lib, &later).unwrap();
    assert!(
        notice.contains("Check has other parameters in Lib.cs:"),
        "{notice}"
    );
    assert!(notice.contains("Calls.cs:3 in a string:"), "{notice}");
    // A new overload makes a lookup by name ambiguous.
    let overload = lib.replace(
        "        return true;\n    }\n",
        "        return true;\n    }\n\n    public static bool Check(string path) { return true; }\n",
    );
    let notice = edited(root.path(), "Lib.cs", lib, &overload).unwrap();
    assert!(
        notice.contains("Check has other parameters in Lib.cs:"),
        "{notice}"
    );
    // A signature leaves out the comma that ends a list split over lines, so a parameter
    // added on the line of the closing parenthesis still reaches the header.
    // A script that calls the function by name hears of it; Rust itself cannot.
    let rust = "pub fn check_all(\n    project: &str,\n    path: &str,\n) {\n}\n";
    let registry = "def register(table):\n    table.call(\"check_all\", PROJECT, PATH)\n";
    let root = indexed(&[("src/lib.rs", rust), ("tools/registry.py", registry)]);
    let added = rust.replace(") {", "    strict: bool,\n) {");
    let notice = edited(root.path(), "src/lib.rs", rust, &added).unwrap();
    assert!(
        notice.contains("check_all has other parameters in src/lib.rs:"),
        "{notice}"
    );
    assert!(
        notice.contains("tools/registry.py:2 in a string:"),
        "{notice}"
    );
    let body = rust.replace("{\n}", "{\n    let _ = path;\n}");
    assert_eq!(edited(root.path(), "src/lib.rs", rust, &body), None);
    // The changed lines are whole lines in both texts.
    assert_eq!(changed_lines("a\nb\nc\n", "a\nx\nc\n"), (2..3, 2..3));
    assert_eq!(changed_lines("a\nb\n", "a\nx\nb\n"), (2..3, 2..5));
    assert_eq!(changed_lines("ab", "ab ✓"), (0..2, 0..6));
}

#[test]
fn a_shader_parameter_removed_while_code_sets_it_by_name_is_reported() {
    let effect = "// Rain streaks\nfloat2 Wind;\nfloat Streak = 1;\ncbuffer Frame\n{\n    float4x4 ViewProjection;\n};\nfloat4 Shade(float2 uv : TEXCOORD0) : COLOR0\n{\n    float2 local = uv * Wind;\n    return float4(local, Streak, 1);\n}\ntechnique Precipitation { pass Fall { PixelShader = compile ps_3_0 Shade(); } }\n";
    assert_eq!(
        shader_names(effect).into_iter().collect::<Vec<_>>(),
        [
            "Frame",
            "Precipitation",
            "Shade",
            "Streak",
            "ViewProjection",
            "Wind"
        ]
    );
    let code = "class Rain\n{\n    void Apply(Effect effect, Vector2 wind)\n    {\n        var p = effect.Parameters;\n        p[\"Wind\"].SetValue(wind);\n        p[\"ViewProjection\"].SetValue(Matrix.Identity);\n    }\n}\n";
    let root = indexed(&[("Effects/Rain.fx", effect), ("Rain.cs", code)]);
    let (before, after) = edit(root.path(), "Effects/Rain.fx", "float2 Wind;\n", "");
    let notice = edited(root.path(), "Effects/Rain.fx", &before, &after).unwrap();
    assert!(
        notice.contains("Wind is no longer defined in Effects/Rain.fx:"),
        "{notice}"
    );
    assert!(
        notice.contains("Rain.cs:6 in a string: p[\"Wind\"].SetValue(wind);"),
        "{notice}"
    );
    assert!(notice.contains("Effects/Rain.fx:9 code:"), "{notice}");
    assert!(!notice.contains("ViewProjection"), "{notice}");

    // One declaration can name several parameters; a function's parameters are not among them.
    assert_eq!(
        shader_names("float UseFog,FogRadius = 2,Offsets[4] : register(c4);\nfloat4 Blend(float a, float b) { return a; }\n")
            .into_iter()
            .collect::<Vec<_>>(),
        ["Blend", "FogRadius", "Offsets", "UseFog"]
    );
    // Another effect that declares the parameter too uses its own, so only the strings
    // that set it by name are reported, and the notice says that it is defined elsewhere.
    let snow = "float Depth,Wind;\nfloat4 Drift(float2 uv : TEXCOORD0) : COLOR0 { return float4(uv * Wind, Depth, 1); }\n";
    let root = indexed(&[
        ("Effects/Rain.fx", effect),
        ("Effects/Snow.fx", snow),
        ("Rain.cs", code),
    ]);
    let (before, after) = edit(root.path(), "Effects/Rain.fx", "float2 Wind;\n", "");
    let notice = edited(root.path(), "Effects/Rain.fx", &before, &after).unwrap();
    assert!(
        notice
            .contains("Wind is no longer defined in Effects/Rain.fx (other files define it too):"),
        "{notice}"
    );
    assert!(notice.contains("Rain.cs:6 in a string:"), "{notice}");
    assert!(
        !notice.contains("Snow.fx") && !notice.contains("Rain.fx:9"),
        "{notice}"
    );
}

#[test]
fn nothing_is_reported_when_the_edit_takes_every_use_with_it() {
    let root = indexed(&[
        (
            "lib.py",
            "def area(width, height):\n    return width * height\n\nprint(area(2, 3))\n",
        ),
        ("notes.md", "Area is width times height.\n"),
    ]);
    let (before, after) = edit(
        root.path(),
        "lib.py",
        "def area(width, height):\n    return width * height\n\nprint(area(2, 3))\n",
        "print(6)\n",
    );
    assert_eq!(edited(root.path(), "lib.py", &before, &after), None);
    // A broken edit that hides a definition from the parser, but not its text, is quiet.
    let broken = "def ok():\n    pass\n\ndef area(width, height:\n    return width * height\n";
    assert_eq!(
        edited(
            root.path(),
            "lib.py",
            "def ok():\n    pass\n\ndef area(width, height):\n    return width * height\n",
            broken
        ),
        None
    );
}

#[test]
fn a_name_defined_elsewhere_reports_only_strings_that_bind_it() {
    let root = indexed(&[
        ("a.py", "def refresh():\n    pass\n"),
        ("b.py", "def refresh():\n    pass\n"),
        (
            "c.py",
            "from a import refresh\nrefresh()\nhandlers = {'refresh': refresh}\nlabel = 'refresh the page'\n",
        ),
        ("guide.md", "Call refresh after loading.\n"),
    ]);
    let (before, after) = edit(root.path(), "a.py", "def refresh():\n    pass\n", "");
    let notice = edited(root.path(), "a.py", &before, &after).unwrap();
    assert!(notice.contains("c.py:3 in a string:"), "{notice}");
    // Code may mean the other definition, a label is prose and an ordinary word in
    // documentation is not a reference.
    assert!(!notice.contains("c.py:2"), "{notice}");
    assert!(!notice.contains("c.py:4"), "{notice}");
    assert!(!notice.contains("guide.md"), "{notice}");
}

#[test]
fn package_names_and_options_are_not_bindings() {
    let root = indexed(&[
        ("src/store.rs", "pub fn shared() {}\npub fn keep() {}\n"),
        ("Cargo.lock", "[[package]]\nname = \"shared\"\n"),
        (
            "build.rs",
            "fn main() { link(\"--shared\"); link(\"wasm-bindgen-shared\"); }\n",
        ),
        ("deps.json", "{\"foreign-types-shared\": \"1.0\"}\n"),
        ("scripts/calls.py", "library.call(\"shared\")\n"),
    ]);
    let (before, after) = edit(root.path(), "src/store.rs", "pub fn shared() {}\n", "");
    let notice = edited(root.path(), "src/store.rs", &before, &after).unwrap();
    assert!(
        notice.contains("scripts/calls.py:1 in a string:"),
        "{notice}"
    );
    // A lock file names packages, and a hyphen joins words that no identifier holds.
    for other in ["Cargo.lock", "build.rs", "deps.json"] {
        assert!(!notice.contains(other), "{notice}");
    }
}

#[test]
fn a_rust_string_or_a_common_word_in_another_language_does_not_call_a_rust_function() {
    let root = indexed(&[
        (
            "src/search.rs",
            "pub fn walk() {}\npub fn keep() { say(\"walk\"); }\n",
        ),
        (
            "src/main.rs",
            "mod search;\nfn main() { search::walk(); }\n",
        ),
        (
            "src/tools.rs",
            "pub fn run(name: &str) { match name { \"walk\" => {} _ => {} } }\n",
        ),
        (
            "tests/bench.py",
            "for root, dirs, files in os.walk(path):\n    pass\n",
        ),
        ("ui/app.js", "invoke(\"walk\");\n"),
        (
            "tests/checks.py",
            "CHECK = r'''\nfn walks() { crate::search::walk(); }\n'''\n",
        ),
        (
            "docs/search.md",
            "`search::walk` visits each file.\nThen take a walk.\n",
        ),
        (
            "docs/index.md",
            "A walk through the index: it keeps one row for each file that it has read, and \
             the map reads those rows to answer. `search::walk` visits each file.\n",
        ),
    ]);
    let (before, after) = edit(root.path(), "src/search.rs", "pub fn walk() {}\n", "");
    let notice = edited(root.path(), "src/search.rs", &before, &after).unwrap();
    // A call by name from another language counts. Rust code is the compiler's to check.
    assert!(notice.contains("ui/app.js:1 in a string:"), "{notice}");
    assert!(
        !notice.contains("src/main.rs")
            && notice.contains("  and 1 code reference in 1 file, which the compiler checks\n"),
        "{notice}"
    );
    // The Rust strings name a tool, also in the file itself, and Python's os.walk is its own.
    assert!(
        !notice.contains("src/tools.rs")
            && !notice.contains("  src/search.rs:")
            && !notice.contains("tests/bench.py"),
        "{notice}"
    );
    // Written after its module, the common word names this function.
    assert!(notice.contains("tests/checks.py:2 code:"), "{notice}");
    assert!(
        notice.contains("docs/search.md:1 in documentation:")
            && !notice.contains("docs/search.md:2"),
        "{notice}"
    );
    // A long line is shown where it writes the module.
    assert!(
        notice.contains("docs/index.md:1 in documentation: …")
            && notice.contains("`search::walk` visits each file."),
        "{notice}"
    );
}

#[test]
fn a_rust_string_does_not_call_a_rust_macro() {
    let rule = "macro_rules! ensure { () => {} }\n";
    let root = indexed(&[
        ("src/check.rs", rule),
        (
            "src/tools.rs",
            "pub fn run(name: &str) { match name { \"ensure\" => {} _ => {} } }\n",
        ),
    ]);
    let (before, after) = edit(root.path(), "src/check.rs", rule, "");
    let notice = edited(root.path(), "src/check.rs", &before, &after);
    assert!(notice.is_none(), "{notice:?}");
}

#[test]
fn a_shared_name_counts_only_strings_in_files_that_name_its_type() {
    let root = indexed(&[
        (
            "Game/Root.cs",
            "class Root\n{\n    void Draw(int frame) {}\n}\n",
        ),
        (
            "Game/Terrain.cs",
            "class Terrain\n{\n    void Draw(int frame) {}\n}\n",
        ),
        (
            "Checks/Frames.cs",
            "class Frames { void Run(Root root) { Call(root, \"Draw\", 1); } }\n",
        ),
        (
            "Checks/Other.cs",
            "class Other { void Run(object game) { Call(game, \"Draw\", 1); } }\n",
        ),
    ]);
    let (before, after) = edit(root.path(), "Game/Terrain.cs", "int frame", "");
    // No file that calls Draw by name names Terrain.
    assert_eq!(
        edited(root.path(), "Game/Terrain.cs", &before, &after),
        None
    );
    let (before, after) = edit(root.path(), "Game/Root.cs", "int frame", "");
    let notice = edited(root.path(), "Game/Root.cs", &before, &after).unwrap();
    assert!(
        notice.contains("Draw has other parameters in Game/Root.cs (other files define it too):\n  Checks/Frames.cs:1 in a string:"),
        "{notice}"
    );
    assert!(!notice.contains("Checks/Other.cs"), "{notice}");
}

#[test]
fn a_line_that_writes_the_type_counts_where_other_files_define_the_name() {
    let draw = "class Root\n{\n    void Draw(int frame) {}\n}\n";
    let root = indexed(&[
        ("Game/Root.cs", draw),
        (
            "Game/Terrain.cs",
            "class Terrain\n{\n    void Draw(int frame) {}\n}\n",
        ),
        (
            "docs/drawing.md",
            "`Root.Draw` paints the frame.\n`Terrain.Draw` paints the ground.\nDraw once.\n",
        ),
    ]);
    let method = "    void Draw(int frame) {}\n";
    let (before, after) = edit(root.path(), "Game/Root.cs", method, "");
    let notice = edited(root.path(), "Game/Root.cs", &before, &after).unwrap();
    assert!(
        notice.contains("Draw is no longer defined in Game/Root.cs (other files define it too):\n  docs/drawing.md:1 in documentation:"),
        "{notice}"
    );
    assert!(
        !notice.contains("docs/drawing.md:2") && !notice.contains("docs/drawing.md:3"),
        "{notice}"
    );
    // A changed parameter list is the compiler's to check, so a document does not count.
    fs::write(root.path().join("Game/Root.cs"), draw).unwrap();
    let (before, after) = edit(root.path(), "Game/Root.cs", "int frame", "");
    assert_eq!(edited(root.path(), "Game/Root.cs", &before, &after), None);
}

#[test]
fn a_long_line_is_shown_around_the_name() {
    let line = format!(
        "    Check({}, Field<int>(game, \"_surfaceColorStamps\"));",
        "\"_surfaceBaseKnown\", ".repeat(8)
    );
    let none = Defined::default();
    let places = scan("Checks.cs", &line, "_surfaceColorStamps", &none);
    let text = &places[0].text;
    assert!(
        text.starts_with('…') && text.contains("\"_surfaceColorStamps\"));"),
        "{text}"
    );
    assert!(text.chars().count() <= EXCERPT + 2, "{text}");
    // A short line is shown whole.
    assert_eq!(
        scan("Checks.cs", "  Call(game, \"Draw\");", "Draw", &none)[0].text,
        "Call(game, \"Draw\");"
    );
}

#[test]
fn a_distinctive_name_in_documentation_and_data_is_reported() {
    let root = indexed(&[
        (
            "src/weather.rs",
            "pub fn advance_season_coverage() {}\npub fn keep() {}\n",
        ),
        ("docs/weather.md", "`advance_season_coverage` melts snow.\n"),
        (
            "docs/ARCHIVE/2025/weather.md",
            "`advance_season_coverage` melted snow.\n",
        ),
        (
            "data/hooks.json",
            "{\"after_turn\": \"advance_season_coverage\"}\n",
        ),
    ]);
    let (before, after) = edit(
        root.path(),
        "src/weather.rs",
        "pub fn advance_season_coverage() {}\n",
        "",
    );
    let notice = edited(root.path(), "src/weather.rs", &before, &after).unwrap();
    assert!(notice.contains("data/hooks.json:1 in data:"), "{notice}");
    assert!(
        notice.contains("docs/weather.md:1 in documentation:"),
        "{notice}"
    );
    let data = notice.find("in data").unwrap();
    assert!(data < notice.find("in documentation").unwrap(), "{notice}");
    // An archive is history, which the edit must not change.
    assert!(!notice.contains("ARCHIVE"), "{notice}");
}

#[test]
fn without_an_index_only_the_edited_file_is_read() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("checks.py"), "CALLS = [\"area\"]\n").unwrap();
    let area = "def area(width, height):\n    return width * height\n\n";
    let lib = format!("{area}print(area(2, 3))\n");
    let notice = edited(root.path(), "lib.py", &lib, "print(area(2, 3))\n").unwrap();
    // Python is not compiled, so the call is listed.
    let call = "lib.py:1 code: print(area(2, 3))";
    assert!(notice.contains(call), "{notice}");
    assert!(!notice.contains("checks.py"), "{notice}");
    // In C# the rest of the file is the compiler's to check.
    fs::write(root.path().join("Checks.cs"), CHECKS).unwrap();
    let after = RENDERER.replacen("    private int _rippleVertices;\n", "", 1);
    assert_eq!(edited(root.path(), "Renderer.cs", RENDERER, &after), None);
    assert!(!root.path().join(".siecode").exists());
}

#[test]
fn the_hook_answers_claude_code_with_context_for_the_agent() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    let (before, _) = edit(
        root.path(),
        "Renderer.cs",
        "    private int _rippleVertices;\n",
        "",
    );
    let file = root.path().join("Renderer.cs");
    let event = json!({
        "hook_event_name": "PostToolUse",
        "tool_name": "Edit",
        "cwd": root.path(),
        "tool_input": {"file_path": file, "old_string": "    private int _rippleVertices;\n", "new_string": ""},
        "tool_response": {"originalFile": before},
    });
    let notice = |event: &Value, started: Option<&Path>| {
        let answer: Value = serde_json::from_str(&answer(&event.to_string(), started)?).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        Some(
            answer["hookSpecificOutput"]["additionalContext"]
                .as_str()?
                .to_owned(),
        )
    };
    assert!(
        notice(&event, None)
            .unwrap()
            .contains("Checks.cs:5 in a string:")
    );
    // The file keeps "\r\n" line ends, which Claude Code reports as "\n".
    let after = fs::read_to_string(&file).unwrap();
    fs::write(&file, after.replace('\n', "\r\n")).unwrap();
    let crlf = notice(&event, None).unwrap();
    assert!(crlf.contains("Checks.cs:5 in a string:"), "{crlf}");
    assert!(crlf.contains("and 1 code reference in 1 file"), "{crlf}");
    // After a cd into a subfolder the project is still where Claude Code started.
    let mut moved = event.clone();
    fs::create_dir(root.path().join("docs")).unwrap();
    moved["cwd"] = json!(root.path().join("docs"));
    assert_eq!(notice(&moved, None), None);
    assert!(
        notice(&moved, Some(root.path()))
            .unwrap()
            .contains("Checks.cs:5 in a string:")
    );
    // Another event, a new file or a file outside the project says nothing.
    let mut other = event.clone();
    other["hook_event_name"] = json!("PreToolUse");
    assert_eq!(answer(&other.to_string(), None), None);
    let mut created = event.clone();
    created["tool_name"] = json!("Write");
    created["tool_response"] = json!({"originalFile": null});
    created["tool_input"] = json!({"file_path": file, "content": "class Renderer {}"});
    assert_eq!(answer(&created.to_string(), None), None);
    let mut outside = event;
    outside["tool_input"]["file_path"] = json!(r"C:\elsewhere\Renderer.cs");
    assert_eq!(answer(&outside.to_string(), None), None);
    assert_eq!(answer("not json", None), None);
}

/// What Claude Code tells its hook after a command.
pub(super) fn command_event(root: &Path, command: &str, failed: bool) -> Value {
    json!({
        "hook_event_name": if failed { "PostToolUseFailure" } else { "PostToolUse" },
        "tool_name": "Bash",
        "cwd": root,
        "duration_ms": 400,
        "tool_input": {"command": command},
    })
}

pub(super) fn told(event: &Value) -> Option<String> {
    let answer: Value = serde_json::from_str(&answer(&event.to_string(), None)?).unwrap();
    let answer = &answer["hookSpecificOutput"];
    assert_eq!(answer["hookEventName"], event["hook_event_name"]);
    Some(answer["additionalContext"].as_str()?.to_owned())
}

/// Set a file's time as if it was written some seconds ago.
fn written_ago(path: &Path, seconds: u64) {
    let time = std::time::SystemTime::now() - Duration::from_secs(seconds);
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

#[test]
fn a_command_that_changes_a_file_is_told_the_same_as_an_edit() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    let root = root.path();
    let file = root.join("Renderer.cs");
    let field = "    private int _rippleVertices;\n";
    let rows = |notice: &str| notice.split_once('\n').unwrap().1.to_owned();
    let (before, after) = edit(root, "Renderer.cs", field, "");
    let expected = edited(root, "Renderer.cs", &before, &after).unwrap();
    assert!(expected.starts_with("SIECode checked this edit."));
    let restore = || {
        fs::write(&file, RENDERER).unwrap();
        written_ago(&file, 60);
        project_search::sync(root, &AtomicBool::new(false)).unwrap();
    };
    for (command, failed, asked) in [
        ("python tools/clean.py", false, false),
        ("sed -i '/_rippleVertices;/d' Renderer.cs", false, false),
        ("git apply clean.patch", false, false),
        // It changed the file and failed later.
        ("python tools/clean.py && cargo test", true, false),
        // A question about the project updated the index before the hook ran.
        ("python tools/clean.py", false, true),
    ] {
        restore();
        fs::write(&file, &after).unwrap();
        if asked {
            project_search::sync(root, &AtomicBool::new(false)).unwrap();
        }
        let event = command_event(root, command, failed);
        let notice = told(&event).unwrap_or_else(|| panic!("nothing after {command}"));
        assert!(
            notice.starts_with("SIECode checked what this command changed."),
            "{notice}"
        );
        assert_eq!(rows(&notice), rows(&expected), "{command}");
        // Each change is told once.
        assert_eq!(told(&event), None, "{command}");
    }
}

#[test]
fn commands_that_changed_nothing_themselves_say_nothing() {
    let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
    let root = root.path();
    let file = root.join("Renderer.cs");
    let changed = RENDERER.replace("    private int _rippleVertices;\n", "");
    let write = |seconds: u64| {
        fs::write(&file, &changed).unwrap();
        written_ago(&file, seconds);
    };
    // The user changed the file earlier.
    write(120);
    assert_eq!(told(&command_event(root, "python tools/x.py", false)), None);
    fs::write(&file, RENDERER).unwrap();
    written_ago(&file, 60);
    project_search::sync(root, &AtomicBool::new(false)).unwrap();
    // Another version of the files, a command that only reads, and one that goes on.
    write(0);
    assert_eq!(told(&command_event(root, "git checkout main", false)), None);
    fs::write(&file, RENDERER).unwrap();
    written_ago(&file, 60);
    project_search::sync(root, &AtomicBool::new(false)).unwrap();
    write(0);
    assert_eq!(told(&command_event(root, "cat Renderer.cs", false)), None);
    let mut background = command_event(root, "python tools/x.py", false);
    background["tool_input"]["run_in_background"] = json!(true);
    assert_eq!(told(&background), None);
    // The change is still there to be told of.
    assert!(told(&command_event(root, "python tools/x.py", false)).is_some());
    // Without an index there is nothing to compare with, and none is made.
    let bare = tempfile::tempdir().unwrap();
    fs::write(bare.path().join("Renderer.cs"), &changed).unwrap();
    let event = command_event(bare.path(), "python tools/x.py", false);
    assert_eq!(told(&event), None);
    assert!(!bare.path().join(".siecode").exists());
}

#[test]
fn a_file_that_went_earlier_is_not_put_down_to_the_next_command() {
    let drops = "class Rain\n{\n    int _drops;\n}\n";
    let uses = "class More { void Run(Rain rain) { Field<int>(rain, \"_drops\"); } }\n";
    let gone = || {
        let root = indexed(&[("old/Rain.cs", drops), ("More.cs", uses)]);
        fs::create_dir(root.path().join("new")).unwrap();
        fs::rename(
            root.path().join("old/Rain.cs"),
            root.path().join("new/Rain.cs"),
        )
        .unwrap();
        root
    };
    let (moved, removed) = (gone(), gone());
    // Its folder went too, so the one above tells the time.
    fs::remove_dir_all(removed.path().join("old")).unwrap();
    fs::remove_dir_all(removed.path().join("new")).unwrap();
    // Longer than the command ran and what the check allows for.
    std::thread::sleep(super::SLACK + Duration::from_secs(1));
    for root in [&moved, &removed] {
        let event = command_event(root.path(), "python tools/x.py", false);
        assert_eq!(told(&event), None);
    }
}

#[test]
fn a_command_over_several_files_gets_one_notice() {
    let root = indexed(&[
        ("Renderer.cs", RENDERER),
        ("Checks.cs", CHECKS),
        ("Rain.cs", "class Rain\n{\n    int _drops;\n}\n"),
        (
            "More.cs",
            "class More { void Run(Rain rain) { Field<int>(rain, \"_drops\"); } }\n",
        ),
        ("Part.cs", "partial class Sky\n{\n    int _clouds;\n}\n"),
        ("Part.More.cs", "partial class Sky\n{\n}\n"),
        (
            "See.cs",
            "class See { void Run(Sky sky) { Field<int>(sky, \"_clouds\"); } }\n",
        ),
    ]);
    let root = root.path();
    // Renamed everywhere: nothing is left behind.
    for file in ["Renderer.cs", "Checks.cs"] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        fs::write(root.join(file), text.replace("_rippleVertices", "_ripples")).unwrap();
    }
    let event = command_event(root, "python tools/rename.py", false);
    assert_eq!(told(&event), None);
    // Moved to another part of the same class.
    fs::write(root.join("Part.cs"), "partial class Sky\n{\n}\n").unwrap();
    fs::write(
        root.join("Part.More.cs"),
        "partial class Sky\n{\n    int _clouds;\n}\n",
    )
    .unwrap();
    assert_eq!(told(&event), None);
    // One field is gone and one file with another.
    edit(root, "Renderer.cs", "    private int _ripples;\n", "");
    fs::remove_file(root.join("Rain.cs")).unwrap();
    let notice = told(&event).unwrap();
    assert!(
        notice.contains("_ripples is no longer defined in Renderer.cs:"),
        "{notice}"
    );
    assert!(
        notice.contains("_drops is no longer defined in Rain.cs:"),
        "{notice}"
    );
    assert_eq!(notice.matches("SIECode checked").count(), 1, "{notice}");
}

#[test]
fn a_word_that_only_looks_like_the_name_is_not_reported() {
    let root = indexed(&[
        (
            "tools/page.py",
            "ROWS = 1\nCOLUMNS, PAGE_SIZE = 2, 3\n\ndef card(size):\n    def hidden():\n        pass\n    hidden()\n\ndef paste(part):\n    pass\n\ndef keep(im):\n    im.paste(1)\n",
        ),
        (
            "tools/canvas.py",
            "import image\n\ndef run(canvas):\n    canvas.paste(image.new(), (0, 0))\n    text = 'hidden'\n",
        ),
        (
            "tools/use.py",
            "import page\n\ndef run(size):\n    page.paste(size)\n    call(page, 'card')\n",
        ),
        (
            "Shop/Pay.cs",
            "class Pay { string Kind() => Pick(\"card\", \"cash\"); string Mode => \"hidden\"; }\n",
        ),
        (
            "Shop/Print.cs",
            "class Print {\n    void Run() { Use(\"PAGE_SIZE\"); }\n    [JsonPropertyName(\"PAGE_SIZE\")] int Size;\n}\n",
        ),
    ]);
    let root = root.path();
    let notice = |old: &str, new: &str| {
        let (before, after) = edit(root, "tools/page.py", old, new);
        let notice = edited(root, "tools/page.py", &before, &after);
        fs::write(root.join("tools/page.py"), before).unwrap();
        notice
    };
    // Still defined, now together with another.
    assert_eq!(
        notice(
            "ROWS = 1\nCOLUMNS, PAGE_SIZE = 2, 3\n",
            "ROWS, COLUMNS, PAGE_SIZE = 1, 2, 3\n"
        ),
        None
    );
    assert!(
        notice("COLUMNS, PAGE_SIZE = 2, 3", "COLUMNS = 2")
            .unwrap()
            .contains(concat!(
                "  Shop/Print.cs:2 in a string: void Run() { Use(\"PAGE_SIZE\"); }\n",
                "A name in a string"
            ))
    );
    // A function inside a function has no name outside it.
    assert_eq!(
        notice(
            "    def hidden():\n        pass\n    hidden()\n",
            "    pass\n"
        ),
        None
    );
    // The word for a way to pay is not the function, but a file that names its module may
    // mean it.
    let card = notice("def card(size):", "def ticket(size):").unwrap();
    assert!(card.contains("tools/use.py:5 in a string"), "{card}");
    assert!(!card.contains("Pay.cs"), "{card}");
    // Neither is a method of an image.
    let paste = notice("def paste(part):\n    pass\n\n", "").unwrap();
    assert!(paste.contains("tools/use.py:4 code"), "{paste}");
    assert!(!paste.contains("canvas.py"), "{paste}");
    assert!(!paste.contains("  tools/page.py:"), "{paste}");
}

#[test]
fn each_check_can_be_followed_in_the_log() {
    let root = indexed(&[("Renderer.cs", RENDERER)]);
    let took = Duration::from_millis(12);
    record(root.path(), "Bash", took, "no code changed", None);
    record(root.path(), "Codex", took, "Renderer.cs", Some("notice"));
    let log = fs::read_to_string(root.path().join(LOG)).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2, "{log}");
    assert!(
        lines[0].ends_with("  Bash  12 ms  silent  no code changed"),
        "{log}"
    );
    assert!(
        lines[1].ends_with("  Codex  12 ms  notice  Renderer.cs"),
        "{log}"
    );
}

#[test]
fn positions_tell_code_comments_and_strings_apart() {
    let at = |line: &str, name: &str| line.find(name).unwrap();
    let line = "let a = call(\"name\"); // name";
    assert!(matches!(
        position("rs", line, at(line, "name")),
        Position::String("name")
    ));
    assert!(matches!(
        position("rs", line, line.rfind("name").unwrap()),
        Position::Comment
    ));
    let line = "x = 'name' # name";
    assert!(matches!(
        position("py", line, at(line, "name")),
        Position::String("name")
    ));
    assert!(matches!(
        position("py", line, line.rfind("name").unwrap()),
        Position::Comment
    ));
    // A C# character literal is not a string.
    let line = "if (c == '\"') name();";
    assert!(matches!(
        position("cs", line, at(line, "name")),
        Position::Code
    ));
    let line = "/* name */ call();";
    assert!(matches!(
        position("rs", line, at(line, "name")),
        Position::Comment
    ));
    assert_eq!(
        parameters("public void Rain(float time, int wind)", "Rain"),
        "(float time, int wind)"
    );
    assert_eq!(parameters("int Count", "Count"), "int Count");
    assert_eq!(count("a_b ab a_b2 a_b", "a_b"), 2);
    assert_eq!(words("a_b ab a_b2 a_b\n(a_b)")["a_b"], 3);
    assert_eq!(count("a_b ab a_b2 a_b\n(a_b)", "a_b"), 3);
}
