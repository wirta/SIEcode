// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The settings that belong to the open project: what its folders are for, and its index.
use super::*;

/// What the button of a label's row does.
#[derive(Clone, Copy)]
enum Change {
    Remove,
    Exclude,
    Add,
}

impl Change {
    fn name(self) -> &'static str {
        match self {
            Self::Remove => "Remove",
            Self::Exclude => "Exclude",
            Self::Add => "Add",
        }
    }

    /// The label that the entry's pattern has afterwards.
    fn label(self, entry: &Entry) -> Option<Label> {
        match self {
            Self::Remove => None,
            Self::Exclude => Some(Label::Code),
            Self::Add => Some(entry.label),
        }
    }
}

/// What a pattern covers, on one line.
fn describe_entry(entry: &Entry) -> String {
    let pattern = entry.pattern.trim_start_matches('/');
    let title = entry.label.title();
    match entry.files.len() {
        0 if entry.label == Label::Ignore => format!("{pattern} · {title}"),
        1 => format!("{pattern} · {title} · 1 file"),
        files => format!("{pattern} · {title} · {files} files"),
    }
}

/// One pattern with its label and buttons, and its files below it while they are listed.
fn label_row(
    ui: &mut Ui,
    entry: &Entry,
    change: Change,
    idle: bool,
    listed: &mut Option<String>,
) -> Option<Action> {
    const SHOWN: usize = 100;
    let mut action = None;
    let open = listed.as_deref() == Some(&entry.pattern);
    ui.horizontal(|ui| {
        if button(change.name()).enabled(idle).clicked(ui) {
            let changed = (entry.pattern.clone(), change.label(entry));
            action = Some(Action::Labels(Some(changed)));
        }
        let name = if open { "Hide" } else { "Show" };
        let files = !entry.files.is_empty();
        if button(name).enabled(files).clicked(ui) {
            *listed = (!open).then(|| entry.pattern.clone());
        }
        ui.add(egui::Label::new(pixel(describe_entry(entry), 19.0)).truncate());
    });
    if open {
        // One file can be taken out of what already counts as something else.
        let taken = !matches!(change, Change::Add) && entry.label != Label::Code;
        for path in entry.files.iter().take(SHOWN) {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                if taken && button("Exclude").enabled(idle).clicked(ui) {
                    let changed = (format!("/{path}"), Some(Label::Code));
                    action = Some(Action::Labels(Some(changed)));
                }
                ui.add(egui::Label::new(pixel(path, 17.0)).truncate());
            });
        }
        if entry.files.len() > SHOWN {
            let more = format!("… and {} more", entry.files.len() - SHOWN);
            notice(ui, &more);
        }
    }
    action
}

/// Each part of the index: its name, and how full and how complete it is.
fn index_rows(usage: &Usage) -> Vec<(&'static str, String)> {
    const MB: f64 = 1024.0 * 1024.0;
    let row = |part: &Part, limited: bool| {
        let bytes = part.bytes as f64;
        // A small project's part would otherwise read 0.0 MB, as if nothing were indexed.
        let mut size = if part.bytes > 0 && bytes < 0.1 * MB {
            format!("{:.0} KB", (bytes / 1024.0).ceil())
        } else {
            format!("{:.1} MB", bytes / MB)
        };
        if limited {
            size = format!("{size} of {:.0} MB", part.limit as f64 / MB);
        }
        match part.left_out.len() {
            0 => format!("{size} · all indexed"),
            1 => format!("{size} · 1 file left out"),
            more => format!("{size} · {more} files left out"),
        }
    };
    let mut rows = vec![
        ("Project code", row(&usage.code, false)),
        ("Project data", row(&usage.data, true)),
    ];
    if usage.scratch.files + usage.scratch.left_out.len() > 0 {
        rows.push(("Scratch", row(&usage.scratch, true)));
    }
    rows
}

/// The files the index knows only by name, for the page's output. None when it has them all.
fn left_out_text(usage: &Usage) -> Option<String> {
    const SHOWN: usize = 200;
    let mut text = String::new();
    for (part, title) in [
        (&usage.code, "Project code"),
        (&usage.data, "Project data"),
        (
            &usage.scratch,
            "Scratch, in folders for temporary work that Git does not track",
        ),
    ] {
        if part.left_out.is_empty() {
            continue;
        }
        let _ = writeln!(text, "{title}:");
        for path in part.left_out.iter().take(SHOWN) {
            let _ = writeln!(text, "  {path}");
        }
        if part.left_out.len() > SHOWN {
            let _ = writeln!(text, "  … and {} more", part.left_out.len() - SHOWN);
        }
    }
    (!text.is_empty()).then_some(text)
}

/// A name and its value on one line.
fn fact(ui: &mut Ui, label: &str, value: &str) {
    let size = vec2(ui.available_width(), 24.0);
    let (row, response) = ui.allocate_exact_size(size, Sense::hover());
    let colors = theme::colors();
    theme::text_at(ui.painter(), row.left_center(), label, 19.0, colors.label);
    let at = row.left_center() + vec2(130.0, 0.0);
    theme::text_at(ui.painter(), at, value, 19.0, colors.text);
    let said = format!("{label}: {value}");
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &said));
}

impl Settings {
    /// What the parts of the project are for, which decides how the map treats them.
    pub(super) fn project(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "FOLDERS AND FILES");
        notice(
            ui,
            "Tell SIECode what parts of the project are for. Tests are listed apart from the code they check. An archive stays searchable but is left out of duplicates, impact and edit warnings. Ignored files are not indexed at all. Project code is treated as ordinary code whatever its name says.",
        );
        if available.project.is_none() {
            notice(ui, "Open a project to label its folders.");
            return None;
        }
        let mut action = None;
        if !self.labels_asked {
            self.labels_asked = true;
            action = Some(Action::Labels(None));
        }
        let reading = Arc::clone(&self.labels);
        let reading = reading.lock().expect("labels lock");
        let idle = !reading.busy;
        match &reading.survey {
            None => notice(ui, "Reading the project…"),
            Some(Err(error)) => {
                notice(ui, error);
                if button("Try again").enabled(idle).clicked(ui) {
                    action = Some(Action::Labels(None));
                }
            }
            Some(Ok(survey)) => {
                for (heading, entries, change) in [
                    ("Added by you", &survey.saved, Change::Remove),
                    ("Found automatically", &survey.automatic, Change::Exclude),
                    ("Suggested, not in use", &survey.suggested, Change::Add),
                ] {
                    if entries.is_empty() {
                        continue;
                    }
                    ui.add_space(8.0);
                    ui.label(pixel(heading, 19.0).color(theme::colors().label));
                    for entry in entries {
                        let chosen = label_row(ui, entry, change, idle, &mut self.listed);
                        action = action.or(chosen);
                    }
                }
                if !reading.busy && survey.saved.is_empty() && survey.automatic.is_empty() {
                    notice(
                        ui,
                        "Nothing is labelled yet, so every file is ordinary code or text.",
                    );
                }
            }
        }
        ui.add_space(14.0);
        field(
            ui,
            "Folder, file or pattern",
            &mut self.pattern,
            "Tools/Checks/ or *Checks.cs",
        );
        let typed = self.pattern.trim().to_owned();
        ui.horizontal_wrapped(|ui| {
            for (name, label) in [
                ("Add as tests", Label::Tests),
                ("Add as archive", Label::Archive),
                ("Ignore", Label::Ignore),
                ("Project code", Label::Code),
            ] {
                let ready = idle && !typed.is_empty();
                if button(name).enabled(ready).clicked(ui) {
                    action = Some(Action::Labels(Some((typed.clone(), Some(label)))));
                    self.pattern.clear();
                }
            }
        });
        notice(
            ui,
            "Patterns work as in .gitignore. Labels are kept in the project's .siecode folder on this computer.",
        );
        action
    }

    /// What fills the index that the map and the searches read.
    pub(super) fn project_index(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        notice(
            ui,
            "The searchable copy of the project's text that agents ask instead of reading every file. It is brought up to date before each question.",
        );
        if available.project.is_none() {
            notice(ui, "Open a project to see its index.");
            return None;
        }
        let mut action = None;
        if !self.index_asked {
            self.index_asked = true;
            action = Some(Action::ReadIndex);
        }
        let mut left_out = None;
        match &*self.index.lock().expect("index lock") {
            None => notice(ui, "Reading the index…"),
            Some(Err(error)) => notice(ui, error),
            Some(Ok(usage)) if usage.code.files + usage.data.files == 0 => {
                notice(ui, "This project has not been indexed yet.");
            }
            Some(Ok(usage)) => {
                for (label, value) in index_rows(usage) {
                    fact(ui, label, &value);
                }
                left_out = left_out_text(usage);
            }
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if button("Index project").enabled(available.idle).clicked(ui) {
                action = Some(Action::RebuildSource);
            }
            if button("Show left out")
                .enabled(left_out.is_some())
                .clicked(ui)
            {
                self.archive = left_out.unwrap_or_default();
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_row_tells_what_a_pattern_covers_and_what_its_button_does() {
        let entry = |pattern: &str, label, files: usize| Entry {
            pattern: pattern.into(),
            label,
            files: vec!["a.cs".into(); files],
        };
        let checks = entry("/Tools/Checks/", Label::Tests, 2);
        assert_eq!(describe_entry(&checks), "Tools/Checks/ · Tests · 2 files");
        assert_eq!(
            describe_entry(&entry("/.tmp/", Label::Ignore, 0)),
            ".tmp/ · Ignored"
        );
        assert_eq!(Change::Add.label(&checks), Some(Label::Tests));
        assert_eq!(Change::Exclude.label(&checks), Some(Label::Code));
        assert_eq!(Change::Remove.label(&checks), None);
    }

    #[test]
    fn the_index_page_tells_what_was_left_out_and_hides_absent_scratch() {
        const MB: u64 = 1024 * 1024;
        let part = |files, bytes, limit, left_out: &[&str]| Part {
            files,
            bytes,
            limit,
            left_out: left_out.iter().map(|path| (*path).to_owned()).collect(),
        };
        let mut usage = Usage {
            code: part(9, 12 * MB + MB / 2, 256 * MB, &[]),
            data: part(4, 44 * MB, 64 * MB, &["map.json"]),
            scratch: part(0, 0, 8 * MB, &[]),
        };
        assert_eq!(
            index_rows(&usage),
            [
                ("Project code", "12.5 MB · all indexed".to_owned()),
                (
                    "Project data",
                    "44.0 MB of 64 MB · 1 file left out".to_owned()
                ),
            ]
        );
        assert_eq!(
            left_out_text(&usage).unwrap(),
            "Project data:\n  map.json\n"
        );
        usage.scratch.left_out = vec!["trial/a.py".into(), "trial/b.py".into()];
        assert_eq!(
            index_rows(&usage)[2],
            ("Scratch", "0.0 MB of 8 MB · 2 files left out".to_owned())
        );
        usage.code.bytes = 1500;
        assert_eq!(index_rows(&usage)[0].1, "2 KB · all indexed");
        usage.data.left_out.clear();
        usage.scratch.left_out.clear();
        assert_eq!(left_out_text(&usage), None);
    }
}
