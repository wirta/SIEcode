// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Links in an answer: finding them in its text, what they mean on this computer and opening
//! them. An answer's pictures name their files the same way.
use crate::desktop::theme;
use crate::platform::{LINK_ROOTS, has_drive, link_path, on_network};
use egui::{
    self, Stroke,
    text::{LayoutJob, TextFormat},
};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// A markdown target between its brackets, with a title it may have. One in angle brackets may
/// have spaces, and so may a path on this computer, which agents write without them.
static TARGET: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"(<[^<>\n]+>|(?:[^()\s]|\([^()\s]*\))+|(?:file:|/?(?:{LINK_ROOTS}))(?:[^()<>"\n]|\([^()\n]*\))+?)(?:\s+"[^"\n]*")?"#
    )
});

/// Markdown images, `![text](target)`.
static IMAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
    let target = &*TARGET;
    regex::Regex::new(&format!(r"!\[([^\]\n]*)\]\({target}\)")).expect("valid image pattern")
});

/// Markdown links, `[text](target)`.
static WRITTEN: LazyLock<regex::Regex> = LazyLock::new(|| {
    let target = &*TARGET;
    regex::Regex::new(&format!(r"\[([^\]\n]+)\]\({target}\)")).expect("valid link pattern")
});

/// Links that stand in the text as they are: web and file URLs and full paths. In angle brackets
/// they may have spaces.
static BARE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r#"<((?:(?:https?|file)://|{LINK_ROOTS})[^<>\n]+)>|(?:https?|file)://[^\s<>"'`]+|(?P<path>(?:{LINK_ROOTS})[^\s<>"'`|*?]*)"#
    ))
    .expect("valid link pattern")
});

/// A place in a file after its name: `:12`, `:12:5`, `:12-20`, or a URL's fragment, such as
/// `#L12` or a heading. A `#` in the name of a folder or a file is not one.
static PLACE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?:(?::\d+(?:-\d+)?)+|#[^#./\\]+)$").expect("valid place pattern")
});

/// A markdown link in a text: where it stands, what it shows and its target.
pub(super) struct Link<'a> {
    pub range: std::ops::Range<usize>,
    pub shown: &'a str,
    pub target: &'a str,
}

/// The first markdown link in a text.
pub(super) fn written(text: &str) -> Option<Link<'_>> {
    // Text without one, which is most of it, needs no pattern.
    if !text.contains("](") {
        return None;
    }
    let found = WRITTEN.captures(text)?;
    Some(Link {
        range: found.get(0)?.range(),
        shown: found.get(1)?.as_str(),
        target: bracketless(found.get(2)?.as_str()),
    })
}

/// The first link that stands in a text as it is.
fn bare(text: &str) -> Option<Link<'_>> {
    // A path is not the rest of a longer word or path.
    let found = BARE.captures_iter(text).find(|found| {
        found.name("path").is_none_or(|path| {
            let before = text[..path.start()].chars().next_back();
            !before.is_some_and(|it| it.is_alphanumeric() || "_-./~".contains(it))
        })
    })?;
    let whole = found.get(0)?;
    if let Some(inside) = found.get(1) {
        return Some(Link {
            range: whole.range(),
            shown: inside.as_str(),
            target: inside.as_str(),
        });
    }
    let link = without_punctuation(whole.as_str());
    Some(Link {
        range: whole.start()..whole.start() + link.len(),
        shown: link,
        target: link,
    })
}

fn bracketless(target: &str) -> &str {
    let inside = target.strip_prefix('<').and_then(|t| t.strip_suffix('>'));
    inside.unwrap_or(target)
}

/// Trim the punctuation a sentence puts after a bare link. A closing bracket stays when the
/// link opened one, as web addresses sometimes do.
fn without_punctuation(link: &str) -> &str {
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    for (open, close) in [('(', ')'), ('[', ']')] {
        if link.ends_with(close) && !link.contains(open) {
            link = &link[..link.len() - 1];
        }
    }
    link
}

/// Take a line's markdown images that are on this computer out of it, to be shown under it.
/// Others stay as links: the chat fetches nothing from the web or from another computer.
pub(super) fn pictures<'a>(
    line: &'a str,
    project: Option<&Path>,
) -> (std::borrow::Cow<'a, str>, Vec<PathBuf>) {
    if !line.contains("![") {
        return (line.into(), Vec::new());
    }
    let mut found = Vec::new();
    let line = IMAGE.replace_all(line, |image: &regex::Captures| {
        match local_path(bracketless(&image[2]), project) {
            Some(path) if !on_network(&path) => {
                found.push(path);
                String::new()
            }
            _ => image[0][1..].to_owned(),
        }
    });
    (line, found)
}

/// Append text to a line, with its links underlined. Each link is a section of its own, and
/// `links` gets its section's index and target. Markdown links are taken only outside code.
pub(super) fn append(
    job: &mut LayoutJob,
    links: &mut Vec<(u32, String)>,
    text: &str,
    mut space: f32,
    format: &TextFormat,
    code: bool,
) {
    let mut rest = text;
    loop {
        let (link, is_written) = match (written(rest), bare(rest)) {
            // The target of a markdown link looks like a bare one.
            (Some(written), Some(bare)) if written.range.start < bare.range.start => {
                (written, true)
            }
            (_, Some(bare)) => (bare, false),
            (Some(written), None) => (written, true),
            (None, None) => break,
        };
        let before = &rest[..link.range.start];
        if !before.is_empty() {
            job.append(before, space, format.clone());
            space = 0.0;
        }
        if code && is_written {
            job.append(&rest[link.range.clone()], space, format.clone());
        } else {
            append_link(job, links, link.shown, link.target, space, format);
        }
        space = 0.0;
        rest = &rest[link.range.end..];
    }
    if !rest.is_empty() {
        job.append(rest, space, format.clone());
    }
}

/// Append one link to a line.
pub(super) fn append_link(
    job: &mut LayoutJob,
    links: &mut Vec<(u32, String)>,
    shown: &str,
    target: &str,
    space: f32,
    format: &TextFormat,
) {
    let mut link = format.clone();
    link.color = theme::colors().text;
    link.underline = Stroke::new(theme::LINE, theme::colors().dim);
    links.push((job.sections.len() as u32, target.to_owned()));
    job.append(shown, space, link);
}

/// The link under the pointer in a line drawn at `at`.
pub(super) fn hovered<'a>(
    galley: &egui::Galley,
    at: egui::Pos2,
    pointer: egui::Pos2,
    links: &'a [(u32, String)],
) -> Option<&'a str> {
    let pointer = pointer - at.to_vec2();
    let row = galley
        .rows
        .iter()
        .find(|row| row.rect.y_range().contains(pointer.y))?;
    let glyph = row
        .glyphs
        .iter()
        .find(|glyph| (glyph.pos.x..glyph.pos.x + glyph.advance_width).contains(&pointer.x))?;
    links
        .iter()
        .find(|(section, _)| *section == glyph.section_index)
        .map(|(_, target)| target.as_str())
}

/// Whether a target is a page for the browser.
fn is_web(target: &str) -> bool {
    target.starts_with("http://") || target.starts_with("https://")
}

/// A target's file or folder in the one form that the system's programs take: absolute, and
/// without a place in the file. A relative one starts at the project.
fn local_path(target: &str, project: Option<&Path>) -> Option<PathBuf> {
    let target = PLACE.replace(target, "");
    let scheme = target.get(..5).filter(|s| s.eq_ignore_ascii_case("file:"));
    let Some(scheme) = scheme else {
        let path = link_path(&target, project)?;
        // A file's own name may have what looks like an escape, as downloaded files do.
        if !target.contains('%') || !on_network(&path) && path.exists() {
            return Some(path);
        }
        return link_path(&unescaped(&target)?, project);
    };
    let place = unescaped(&target[scheme.len()..])?;
    let host = place.strip_prefix("//").unwrap_or_default();
    let own = host.strip_prefix("localhost");
    let host = own.filter(|path| path.starts_with('/')).unwrap_or(host);
    match host {
        // file:C:/a, file:/C:/a, file:///C:/a and file://localhost/C:/a
        "" => link_path(&place, None),
        rest if rest.starts_with('/') || has_drive(rest) => link_path(rest, None),
        // file://server/share/a
        rest => link_path(&format!("//{rest}"), None),
    }
}

/// A URL's text with its percent escapes read. What is not an escape stays.
fn unescaped(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut iter = text.bytes();
    while let Some(byte) = iter.next() {
        let hex = |byte: Option<u8>| (byte? as char).to_digit(16);
        if byte == b'%' {
            let mut ahead = iter.clone();
            if let (Some(high), Some(low)) = (hex(ahead.next()), hex(ahead.next())) {
                bytes.push((high * 16 + low) as u8);
                iter = ahead;
                continue;
            }
        }
        bytes.push(byte);
    }
    String::from_utf8(bytes).ok()
}

/// What a target means, told when it is pointed at.
pub(super) fn describe(target: &str, project: Option<&Path>) -> String {
    match local_path(target, project).filter(|_| !is_web(target)) {
        Some(path) if on_network(&path) || path.exists() => path.display().to_string(),
        Some(path) => format!("Not found: {}", path.display()),
        None => target.to_owned(),
    }
}

/// Files the chat opens with their own program. Anything else on this computer, such as a
/// program or a script an answer names, is shown in its folder instead of being run.
const OPENED: [&str; 18] = [
    "htm", "html", "pdf", "png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "txt", "md", "log",
    "csv", "json", "xml", "yaml", "toml",
];

/// Whether a folder or a document is opened with its program, or any other file only shown. None
/// when there is no such file.
fn is_opened(path: &Path) -> Option<bool> {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let document = OPENED.contains(&extension.to_ascii_lowercase().as_str());
    Some(path.metadata().ok()?.is_dir() || document)
}

/// Open a link's target: a web page in the browser, and what is on this computer with the
/// program that the system has for it.
pub(super) fn open(ctx: &egui::Context, target: &str, project: Option<&Path>) {
    if is_web(target) {
        ctx.open_url(egui::OpenUrl::new_tab(target));
        return;
    }
    let Some(path) = local_path(target, project) else {
        return;
    };
    if let Some(opened) = is_opened(&path) {
        let _ = crate::platform::open_file(&path, opened);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    /// A text's line and the targets of its links.
    fn linked(text: &str, code: bool) -> (String, Vec<String>) {
        let (mut job, mut links) = (LayoutJob::default(), Vec::new());
        let plain = theme::format(23.0, 29.9, Color32::WHITE);
        append(&mut job, &mut links, text, 0.0, &plain, code);
        let targets = links.into_iter().map(|(_, target)| target).collect();
        (job.text, targets)
    }

    #[test]
    fn links_are_found_in_text_and_code() {
        let text = "See [docs](https://a.io/x_(y)), file:///D:/My%20Work/a.html, (https://b.io). Or D:\\out\\log.txt";
        let (line, targets) = linked(text, false);
        assert_eq!(
            targets,
            [
                "https://a.io/x_(y)",
                "file:///D:/My%20Work/a.html",
                "https://b.io",
                "D:\\out\\log.txt"
            ]
        );
        assert_eq!(
            line,
            "See docs, file:///D:/My%20Work/a.html, (https://b.io). Or D:\\out\\log.txt"
        );
        let (line, targets) = linked("[a](https://c.io) D:/x/y", true);
        assert_eq!(line, "[a](https://c.io) D:/x/y");
        assert_eq!(targets, ["D:/x/y"]);
    }

    #[test]
    fn targets_may_have_spaces_brackets_and_a_title() {
        let text = "[a](<C:/My Work/ä b.md>), [b](C:/Program Files (x86)/c.txt) and \
                    [d](src/main.rs:12 \"Main\"), <D:/two words/e.md>; [f](not a link)";
        let (line, targets) = linked(text, false);
        assert_eq!(
            targets,
            [
                "C:/My Work/ä b.md",
                "C:/Program Files (x86)/c.txt",
                "src/main.rs:12",
                "D:/two words/e.md"
            ]
        );
        assert_eq!(line, "a, b and d, D:/two words/e.md; [f](not a link)");
    }

    #[cfg(windows)]
    #[test]
    fn every_way_to_write_a_path_becomes_the_one_windows_takes() {
        let project = Path::new(r"D:\work\app");
        for (target, path) in [
            (r"C:\x\y.png", r"C:\x\y.png"),
            ("C:/x/y.png", r"C:\x\y.png"),
            ("/C:/x/y.png", r"C:\x\y.png"),
            ("file:///C:/x/y.png", r"C:\x\y.png"),
            ("FILE:/C:/x/y.png", r"C:\x\y.png"),
            ("file://localhost/C:/x/y.png", r"C:\x\y.png"),
            ("file:///D:/My%20Work/%C3%A4.html", r"D:\My Work\ä.html"),
            ("D:/My%20Work/a.html", r"D:\My Work\a.html"),
            ("file:///D:/100%", r"D:\100%"),
            ("src/main.rs", r"D:\work\app\src\main.rs"),
            ("./src/../docs/a.md", r"D:\work\app\docs\a.md"),
            ("/src/main.rs", r"D:\work\app\src\main.rs"),
            ("src/main.rs:42", r"D:\work\app\src\main.rs"),
            ("C:/x/main.rs:42:7", r"C:\x\main.rs"),
            ("C:/x/main.rs:42-50", r"C:\x\main.rs"),
            ("file:///C:/x/main.rs#L42-L50", r"C:\x\main.rs"),
            ("docs/a.md#the-width", r"D:\work\app\docs\a.md"),
            ("C:/x/C#/main.cs", r"C:\x\C#\main.cs"),
            ("C:/x/note #1.txt", r"C:\x\note #1.txt"),
            ("file://server/share/a.md", r"\\server\share\a.md"),
            ("//server/share/a.md", r"\\server\share\a.md"),
        ] {
            let found = local_path(target, Some(project));
            assert_eq!(
                found.map(|path| path.into_os_string()),
                Some(path.into()),
                "{target}"
            );
        }
        for target in ["mailto:a@b.io", "", "/", "javascript:alert(1)"] {
            assert_eq!(local_path(target, Some(project)), None, "{target}");
        }
        assert_eq!(local_path("src/main.rs", None), None);
    }

    #[test]
    fn documents_are_opened_and_the_rest_is_only_shown() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("my, työ (1)");
        std::fs::create_dir(&project).unwrap();
        for name in ["a b.md", "run.exe", "100%20.txt", "100 .txt"] {
            std::fs::write(project.join(name), "").unwrap();
        }
        let start = |target: &str| {
            let path = local_path(target, Some(&project)).unwrap();
            is_opened(&path).map(|opened| (path, opened))
        };
        let file = |name: &str, opened| Some((project.join(name), opened));
        assert_eq!(start("a%20b.md#top"), file("a b.md", true));
        // A file's own name comes before what its escapes would mean.
        assert_eq!(start("100%20.txt"), file("100%20.txt", true));
        assert_eq!(start("run.exe"), file("run.exe", false));
        let folder = project.display().to_string().replace('\\', "/");
        assert_eq!(start(&folder), Some((project.clone(), true)));
        assert_eq!(start("missing.md"), None);
        assert_eq!(start("a b.md\" /root,x"), None);
        assert!(describe("missing.md", Some(&project)).starts_with("Not found: "));
        assert_eq!(
            describe("https://a.io/b:1", Some(&project)),
            "https://a.io/b:1"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn full_paths_in_a_text_are_links() {
        let text = "In /home/me/a.rs:12, ~/b.md (/tmp/c/). Not src/usr/lib, and/or, 1/2, </div> or /help. \
                    See `/etc/hosts` and </home/my work/d.md>.";
        let (line, targets) = linked(text, false);
        let wanted = [
            "/home/me/a.rs:12",
            "~/b.md",
            "/tmp/c/",
            "/etc/hosts",
            "/home/my work/d.md",
        ];
        assert_eq!(targets, wanted);
        assert_eq!(
            line,
            text.replace("</home/my work/d.md>", "/home/my work/d.md")
        );
        let (_, targets) = linked("[a](/home/my work/a.md) [b](/src/b.rs)", false);
        assert_eq!(targets, ["/home/my work/a.md", "/src/b.rs"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn every_way_to_write_a_path_becomes_the_file_it_names() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("app");
        std::fs::create_dir_all(project.join("src")).unwrap();
        for file in ["src/main.rs", "ä b.md"] {
            std::fs::write(project.join(file), "").unwrap();
        }
        let main = project.join("src/main.rs");
        let full = main.to_str().unwrap();
        for target in [
            "src/main.rs",
            "./src/main.rs:42",
            // From the project's root, as on the web.
            "/src/main.rs:42:7",
            full,
            &format!("{full}:42-50"),
            &format!("file://{full}#L42-L50"),
            &format!("file://localhost{full}"),
        ] {
            assert_eq!(
                local_path(target, Some(&project)),
                Some(main.clone()),
                "{target}"
            );
        }
        let escaped = format!("file://{}/%C3%A4%20b.md", project.display());
        assert_eq!(local_path(&escaped, None), Some(project.join("ä b.md")));
        assert_eq!(
            local_path("/no/such", Some(&project)),
            Some("/no/such".into())
        );
        let home = std::env::home_dir().unwrap();
        assert_eq!(local_path("~/a.md", None), Some(home.join("a.md")));
        for target in [
            "mailto:a@b.io",
            "",
            "/",
            "javascript:alert(1)",
            "D:/x/y",
            "//server/a.md",
        ] {
            assert_eq!(local_path(target, Some(&project)), None, "{target}");
        }
        let text = "One ![a](src/a%20b.png) ![b](</my pictures/b.png>) ![c](https://x.io/c.png)";
        let (line, found) = pictures(text, Some(&project));
        let wanted = [project.join("src/a b.png"), "/my pictures/b.png".into()];
        assert_eq!(found, wanted);
        assert_eq!(line, "One   [c](https://x.io/c.png)");
    }

    #[cfg(windows)]
    #[test]
    fn pictures_come_only_from_this_computer() {
        let project = Path::new(r"D:\work");
        let text = "One ![a](out/a%20b.png) ![b](<C:/my pictures/b.png>) \
                    ![c](https://x.io/c.png) ![d](//server/share/d.png)";
        let (line, found) = pictures(text, Some(project));
        assert_eq!(
            found,
            [
                Path::new(r"D:\work\out\a b.png"),
                Path::new(r"C:\my pictures\b.png")
            ]
        );
        assert_eq!(
            line,
            "One   [c](https://x.io/c.png) [d](//server/share/d.png)"
        );
    }
}
