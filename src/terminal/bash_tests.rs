// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The terminals with the real bash.
use super::*;

const SIZE: Size = Size {
    columns: 130,
    rows: 12,
};
/// A prompt that is alike on every computer, as the user would set it.
const PROMPT: &[u8] = b"PS1='\\w> '; clear\r";

fn open(project: &Path) -> Terminal {
    let mut terminal = Terminal::new(project, FIRST, || {});
    terminal.show(SIZE);
    typed(&terminal, "");
    terminal.send(PROMPT);
    only_prompt(&terminal);
    terminal
}

/// Wait until the screen was cleared and has the new prompt alone.
fn only_prompt(terminal: &Terminal) {
    until(terminal, |text| {
        text.lines().count() == 1 && text.ends_with(">\n")
    });
}

/// Wait until the terminal's text is as wanted, and return it.
fn until(terminal: &Terminal, done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = terminal.state().screen.text();
        if done(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "{text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Wait until this stands at the prompt.
fn typed(terminal: &Terminal, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = terminal.state();
        let typed = state.screen.typed();
        let typed = typed.map(|typed| state.screen.typed_text(&typed));
        if typed.as_deref() == Some(wanted) {
            return;
        }
        let text = state.screen.text();
        drop(state);
        assert!(
            Instant::now() < deadline,
            "{typed:?} is not {wanted:?}: {text}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Give the terminal another width, and wait until bash has drawn its line again. What is typed
/// before that is drawn for the old width, which a busy computer has time for.
fn widen(terminal: &mut Terminal, columns: u16) {
    const QUIET: Duration = Duration::from_millis(200);
    let start = Instant::now();
    terminal.show(Size { columns, ..SIZE });
    loop {
        let heard = terminal.state().heard;
        if heard > start && heard.elapsed() > QUIET {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "bash is silent");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_terminal_runs_bash_and_agents_can_read_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("sub")).unwrap();
    let mut terminal = open(root.path());
    assert_eq!(terminal.command(), None);
    terminal.send(b"cd sub\r");
    until(&terminal, |text| text.ends_with("sub>\n"));
    assert!(terminal.folder().ends_with("sub"));
    terminal.send("printf 'aä€\\n'; (exit 3)\r".as_bytes());
    until(&terminal, |text| text.contains("\naä€\nExit code 3.\n"));
    // A command that the user's history leaves out is known too.
    terminal.send(b" read -p 'your name: ' name; echo hello $name\r");
    until(&terminal, |text| text.contains("\nyour name:"));
    assert!(terminal.command().unwrap().starts_with("read -p 'your"));
    terminal.send(b"world\r");
    until(&terminal, |text| text.contains("\nhello world\n"));
    typed(&terminal, "");
    assert_eq!(terminal.command(), None);
    // Single keys reach the program.
    terminal.send(b"read -n 1 -s key; echo key $key\r");
    until(&terminal, |_| terminal.command().is_some());
    terminal.send(b"q");
    until(&terminal, |text| text.contains("\nkey q\n"));

    std::thread::sleep(SAVE_EVERY * 2);
    let read = read(root.path(), "terminal", &[]).unwrap();
    assert!(read.contains("Exit code 3."), "{read}");
    assert!(read.contains("\nhello world\n"), "{read}");
    assert!(!read.contains('\u{1b}'), "{read}");
}

#[test]
fn the_typed_text_is_known_also_in_a_new_width() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("one-long-name.txt"), "").unwrap();
    // The prompt takes two rows in most of the widths.
    let root = folder.path().join("letters-".repeat(16));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("one-long-name.txt"), "").unwrap();
    for project in [folder.path(), &root] {
        let mut terminal = open(project);
        // Completed by the shell.
        terminal.send(b"ls one-l\t");
        typed(&terminal, "ls one-long-name.txt");
        terminal.send(b"\x15");
        typed(&terminal, "");
        let long = format!("echo {}", "x".repeat(150));
        for text in ["echo kept", &long] {
            terminal.send(text.as_bytes());
            typed(&terminal, text);
            for columns in [121, 200, 150, 120, 175] {
                widen(&mut terminal, columns);
                terminal.send(b"yz");
                typed(&terminal, &format!("{text}yz"));
                terminal.send(b"\x7f\x7f");
                typed(&terminal, text);
                let shown = terminal.state().screen.text();
                assert_eq!(shown.matches(text).count(), 1, "{columns}: {shown}");
            }
            terminal.send(b"\x03");
            typed(&terminal, "");
            terminal.send(b"clear\r");
            only_prompt(&terminal);
            typed(&terminal, "");
        }
    }
}

#[test]
fn a_prompt_changed_in_the_shell_works_too() {
    let root = tempfile::tempdir().unwrap();
    let mut terminal = open(root.path());
    // As a Python environment does, and then as a program that sets the prompt each time.
    terminal.send(b"PS1=\"(venv) $PS1\"\r");
    until(&terminal, |text| text.contains("\n(venv) "));
    terminal.send(b"PS1=\"${PS1}more> \"\r");
    until(&terminal, |text| text.trim_end().ends_with("more>"));
    terminal.send(b"echo kept");
    typed(&terminal, "echo kept");
    terminal.send(b"\r");
    until(&terminal, |text| text.contains("\nkept\n"));
    typed(&terminal, "");
    terminal.send(b"PS1='mine> '\r");
    until(&terminal, |text| text.ends_with("\nmine>\n"));
    typed(&terminal, "");
    assert_eq!(terminal.command(), None);
    // The next line of a command that is not finished, and then no command at all.
    terminal.send(b"if true; then\r");
    until(&terminal, |text| text.ends_with("then\n>\n"));
    assert_eq!(terminal.command(), None);
    terminal.send(b"\x03");
    typed(&terminal, "");
    // The screen is cleared at the prompt, and what was typed stays.
    terminal.send(b"one");
    typed(&terminal, "one");
    terminal.send(b"\x0c");
    until(&terminal, |text| text == "mine> one\n");
    typed(&terminal, "one");
}

#[test]
fn a_program_that_draws_gets_the_size_it_is_seen_at() {
    let root = tempfile::tempdir().unwrap();
    let mut terminal = open(root.path());
    let narrow = Size {
        columns: 44,
        ..SIZE
    };
    terminal.show(narrow);
    terminal.send(b"printf '\\033[?2004h'; read -n 1; printf '\\033[?2004l'; stty size\r");
    until(&terminal, |_| terminal.state().screen.is_drawn());
    terminal.show(narrow);
    terminal.send(b"q");
    until(&terminal, |text| text.contains("12 44\n"));
    typed(&terminal, "");
    terminal.show(narrow);
    assert_eq!(terminal.state().size.columns, COLUMNS);
}

#[test]
fn stopping_ends_what_runs_and_keeps_the_folder_and_the_text() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("sub")).unwrap();
    let mut terminal = open(root.path());
    terminal.send(b"cd sub\r");
    until(&terminal, |text| text.ends_with("sub>\n"));
    // Ctrl+C ends a program and leaves the shell.
    terminal.send(b"echo first; sleep 60\r");
    until(&terminal, |text| text.contains("\nfirst\n"));
    terminal.send(b"\x03");
    until(&terminal, |text| text.contains("Exit code 130."));
    typed(&terminal, "");
    // What runs in the background ends with the shell too.
    terminal.send(b"sleep 61 & echo $! > number; echo second; sleep 60\r");
    until(&terminal, |text| text.contains("\nsecond\n"));
    let number = std::fs::read_to_string(root.path().join("sub/number")).unwrap();
    let process = Path::new("/proc").join(number.trim());
    assert!(process.exists() && terminal.command().is_some());
    terminal.stop();
    assert!(!process.exists());
    assert_eq!(terminal.command(), None);
    typed(&terminal, "");
    assert!(terminal.folder().ends_with("sub"));
    // The shell can also be ended by itself, and Enter starts it again.
    terminal.send(b"exit\r");
    until(&terminal, |text| text.contains("The shell ended."));
    terminal.send(b"x");
    terminal.send(b"\r");
    typed(&terminal, "");
    drop(terminal);
    let text = std::fs::read_to_string(log_file(root.path(), FIRST)).unwrap();
    let places = ["\nfirst", "\nsecond", "Stopped.", "The shell ended."]
        .map(|part| text.find(part).unwrap_or_else(|| panic!("{part}: {text}")));
    assert!(places.is_sorted(), "{text}");
}

#[test]
fn a_terminal_can_show_one_program_that_takes_no_keys() {
    let line = "sh -c 'echo one; sleep 1; echo two; exit 3'";
    let mut terminal = Terminal::of_program(SERVER, line.into(), || {}).unwrap();
    assert!(terminal.only_shows() && terminal.alive());
    assert_eq!(terminal.command().as_deref(), Some(line));
    until(&terminal, |text| text.contains("one"));
    assert_eq!(terminal.take_end(), None);
    terminal.show(SIZE);
    terminal.send(b"typed\x03");
    until(&terminal, |text| text.contains("Ended"));
    assert!(!terminal.alive());
    let output = terminal.state().screen.output();
    assert_eq!(output, "one\ntwo\nEnded with exit code 3.\n");
    assert_eq!((terminal.take_end(), terminal.take_end()), (Some(3), None));
}
