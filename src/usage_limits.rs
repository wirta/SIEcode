// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! How much of Claude Code's and Codex's usage limits is used: the five-hour window and the
//! week. Both are per account. Keep live reports across windows and also check Codex sessions
//! for usage outside SIECode. Only the interrupted thread can authorize continuation.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// One limit window: how much of it is used, and when it starts again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// Percent used, 0 to 100.
    pub used: f32,
    /// When the window resets, in seconds since 1970.
    pub resets_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub five_hours: Option<Window>,
    pub week: Option<Window>,
    /// When the agent reported these, in seconds since 1970.
    pub seen_at: i64,
}

const FIVE_HOURS: u64 = 300;
const WEEK: u64 = 10_080;

fn future_reset(reset: i64, now: i64) -> Option<i64> {
    (reset > now && reset <= now + 5 * 3600).then_some(reset)
}

pub fn claude_reset(info: &Value, now: i64) -> Option<i64> {
    let windows = &info["unifiedWindows"];
    let week = &windows["seven_day"];
    if week["status"] == "rejected" || week["utilization"].as_f64() >= Some(1.0) {
        return None;
    }
    let five = &windows["five_hour"];
    let direct = info["rateLimitType"] == "five_hour";
    if (!info["rateLimitType"].is_null() && !direct)
        || !(five["status"] == "rejected"
            || info["status"] == "rejected"
                && (direct || five["utilization"].as_f64() >= Some(1.0)))
    {
        return None;
    }
    let reset = five["resetsAt"]
        .as_i64()
        .or_else(|| info["resetsAt"].as_i64())?;
    future_reset(reset, now)
}

/// Prefer the app-server event. Only fall back to the interrupted thread's own report.
pub fn codex_reset(error: &Value, snapshot: &Value, thread: &str) -> Option<i64> {
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if error["codexErrorInfo"] != "usageLimitExceeded"
        && !message.contains("hit your usage limit")
        && !message.contains("usage limit exceeded")
    {
        return None;
    }
    let now = now();
    let limits = if snapshot.is_null() {
        let sessions = crate::agent_history::codex_home()?.join("sessions");
        thread_report(&sessions, thread)?
    } else {
        codex_windows(snapshot, now)?
    };
    limits.reset(now)
}

fn thread_report(sessions: &Path, thread: &str) -> Option<Limits> {
    let suffix = format!("-{thread}.jsonl");
    crate::agent_history::codex_files(sessions)
        .into_iter()
        .filter(|file| file.to_string_lossy().ends_with(&suffix))
        .filter_map(|file| from_codex_file(&file))
        .max_by_key(|report| report.seen_at)
}

impl Limits {
    fn reset(&self, now: i64) -> Option<i64> {
        let five = self.five_hours.as_ref()?;
        if self.seen_at < now - 300
            || five.used < 100.0
            || self.week.as_ref().is_some_and(|week| week.used >= 100.0)
        {
            return None;
        }
        future_reset(five.resets_at, now)
    }
}

/// Keep the limits a Claude Code turn reported, its `rate_limit_info`.
pub fn record_claude(info: &Value) {
    let Some(limits) = from_claude(info, now()) else {
        return;
    };
    let Some(path) = limits_file("claude-limits.json") else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    if let Ok(text) = serde_json::to_string(&limits) {
        let _ = std::fs::write(path, text);
    }
}

/// The limits Claude Code last reported to SIECode.
pub fn claude() -> Option<Limits> {
    saved(&limits_file("claude-limits.json")?)
}

fn saved(path: &Path) -> Option<Limits> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn codex_file() -> Option<PathBuf> {
    limits_file("codex-limits.json")
}

/// Persist only the two display windows. A cache failure must not stop an agent turn.
pub fn record_codex(path: &Path, report: &Value) {
    if let Some(limits) = codex_windows(report, now()) {
        let _ = save_codex(path, &limits);
    }
}

fn save_codex(path: &Path, limits: &Limits) -> std::io::Result<()> {
    let Some(folder) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(folder)?;
    // Serialize the compare and replace across SIECode windows. Readers see a complete file.
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    if saved(path).is_some_and(|previous| previous.seen_at > limits.seen_at) {
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut temp, limits)?;
    temp.persist(path)?;
    Ok(())
}

/// Display the latest report across windows and external Codex sessions.
pub fn codex() -> Option<Limits> {
    let live = codex_file().and_then(|path| saved(&path));
    match crate::agent_history::codex_home() {
        Some(home) => latest_codex(&home.join("sessions"), live),
        None => live,
    }
}

fn latest_codex(sessions: &Path, mut latest: Option<Limits>) -> Option<Limits> {
    let mut files: Vec<_> = crate::agent_history::codex_files(sessions)
        .into_iter()
        .filter_map(|path| {
            let modified = path.metadata().ok()?.modified().ok()?;
            Some((
                modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs() as i64,
                path,
            ))
        })
        .collect();
    files.sort_unstable_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (modified, path) in files {
        // A later unrelated write can move a stale transcript to the front of the list.
        if latest
            .as_ref()
            .is_some_and(|report| modified < report.seen_at)
        {
            break;
        }
        if let Some(report) = from_codex_file(&path)
            && latest
                .as_ref()
                .is_none_or(|old| report.seen_at > old.seen_at)
        {
            latest = Some(report);
        }
    }
    latest
}

fn from_claude(info: &Value, seen_at: i64) -> Option<Limits> {
    let windows = &info["unifiedWindows"];
    let window = |key: &str| {
        let window = &windows[key];
        Some(Window {
            used: window["utilization"].as_f64()? as f32 * 100.0,
            resets_at: window["resetsAt"].as_i64()?,
        })
    };
    let limits = Limits {
        five_hours: window("five_hour"),
        week: window("seven_day"),
        seen_at,
    };
    (limits.five_hours.is_some() || limits.week.is_some()).then_some(limits)
}

/// The last limits in a Codex session file. Its windows are named by their length.
fn from_codex_file(path: &Path) -> Option<Limits> {
    // A long-running conversation can be hundreds of MB. Read backwards by block,
    // keeping a split line until its beginning is available.
    let mut file = std::fs::File::open(path).ok()?;
    let mut end = file.metadata().ok()?.len();
    let mut block = vec![0; 64 * 1024];
    let mut tail = Vec::new();
    while end > 0 {
        let size = end.min(block.len() as u64) as usize;
        end -= size as u64;
        file.seek(SeekFrom::Start(end)).ok()?;
        file.read_exact(&mut block[..size]).ok()?;
        let mut lines = block[..size].rsplit(|b| *b == b'\n').peekable();
        while let Some(line) = lines.next() {
            if !tail.is_empty() || (end > 0 && lines.peek().is_none()) {
                tail.extend(line.iter().rev());
                if end > 0 && lines.peek().is_none() {
                    break;
                }
                tail.reverse();
                if let Some(report) = codex_entry(&tail) {
                    return Some(report);
                }
                tail.clear();
            } else if let Some(report) = codex_entry(line) {
                return Some(report);
            }
        }
    }
    None
}

fn codex_entry(line: &[u8]) -> Option<Limits> {
    let line = std::str::from_utf8(line).ok()?;
    if !line.contains("\"rate_limits\"") {
        return None;
    }
    let entry: Value = serde_json::from_str(line).ok()?;
    let seen_at = unix_time(entry["timestamp"].as_str()?)?;
    codex_windows(&entry["payload"]["rate_limits"], seen_at)
}

fn codex_windows(limits: &Value, seen_at: i64) -> Option<Limits> {
    let mut found = Limits {
        five_hours: None,
        week: None,
        seen_at,
    };
    for key in ["primary", "secondary"] {
        let window = &limits[key];
        let Some(used) = window["used_percent"]
            .as_f64()
            .or_else(|| window["usedPercent"].as_f64())
        else {
            continue;
        };
        let Some(resets_at) = window["resets_at"]
            .as_i64()
            .or_else(|| window["resetsAt"].as_i64())
        else {
            continue;
        };
        let window_used = Some(Window {
            used: used as f32,
            resets_at,
        });
        match window["window_minutes"]
            .as_u64()
            .or_else(|| window["windowDurationMins"].as_u64())
        {
            Some(FIVE_HOURS) => found.five_hours = window_used,
            Some(WEEK) => found.week = window_used,
            _ => {}
        }
    }
    (found.five_hours.is_some() || found.week.is_some()).then_some(found)
}

fn limits_file(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        crate::model_settings::app_folder()
            .ok()
            .map(|folder| folder.join(name))
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

/// The time now, in seconds since 1970, to compare with when a window resets.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

/// Seconds since 1970 from an ISO 8601 time such as 2026-12-12T19:38:03.857Z. SQLite, which
/// SIECode already has, converts times and knows the local time zone, so no time library is needed.
fn unix_time(text: &str) -> Option<i64> {
    rusqlite::Connection::open_in_memory()
        .ok()?
        .query_row(
            "SELECT CAST(strftime('%s', ?1) AS INTEGER)",
            [text],
            |row| row.get(0),
        )
        .ok()
}

/// A time as the user's clock shows it: the hour today, otherwise with the weekday.
pub fn local_time(unix: i64) -> String {
    let shown = rusqlite::Connection::open_in_memory().and_then(|db| {
        db.query_row(
            "SELECT CASE
                WHEN date(?1, 'unixepoch', 'localtime') = date('now', 'localtime')
                THEN strftime('%H:%M', ?1, 'unixepoch', 'localtime')
                ELSE substr('SunMonTueWedThuFriSat',
                            1 + 3 * strftime('%w', ?1, 'unixepoch', 'localtime'), 3)
                     || ' ' || strftime('%H:%M', ?1, 'unixepoch', 'localtime')
             END",
            [unix],
            |row| row.get::<_, String>(0),
        )
    });
    shown.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report(time: &str, used: u32) -> String {
        json!({
            "timestamp": time,
            "payload": {"type": "token_count", "rate_limits": {
                "primary": {"used_percent":used,"window_minutes":300,"resets_at":1797094587},
                "secondary": {"used_percent":16,"window_minutes":10080,"resets_at":1797681387}
            }}
        })
        .to_string()
    }

    #[test]
    fn resumed_thread_can_report_from_an_older_folder() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path();
        let old = sessions.join("2026/12/01");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(
            old.join("rollout-resumed.jsonl"),
            report("2026-12-12T16:00:00Z", 100),
        )
        .unwrap();
        // All three newer directories contain files written later, but their usage is stale.
        for day in ["10", "11", "12"] {
            let folder = sessions.join("2026/12").join(day);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("rollout-other.jsonl"),
                report("2026-12-12T15:00:00Z", 10),
            )
            .unwrap();
        }
        let resumed = thread_report(sessions, "resumed").unwrap();
        assert_eq!(resumed.reset(resumed.seen_at), Some(1797094587));
        assert_eq!(thread_report(sessions, "missing"), None);
        assert_eq!(
            thread_report(sessions, "other")
                .unwrap()
                .reset(resumed.seen_at),
            None
        );
        let mut live = resumed.clone();
        live.seen_at -= 10;
        assert_eq!(latest_codex(sessions, Some(live.clone())), Some(resumed));
        live.seen_at += 20;
        live.five_hours.as_mut().unwrap().used = 4.0;
        assert_eq!(latest_codex(sessions, Some(live.clone())), Some(live));
    }

    #[test]
    fn live_reports_survive_invalid_and_older_updates() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings/codex-limits.json");
        let live = json!({
            "primary":{"usedPercent":41,"windowDurationMins":300,"resetsAt":2000},
            "secondary":{"usedPercent":38,"windowDurationMins":10080,"resetsAt":3000},
            "extra":"private"
        });
        record_codex(&path, &live);
        let saved_live = saved(&path).unwrap();
        assert_eq!(saved_live.five_hours.as_ref().unwrap().used, 41.0);
        assert_eq!(saved_live.week.as_ref().unwrap().used, 38.0);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("private"));
        record_codex(&path, &Value::Null);
        let mut older = saved_live.clone();
        older.seen_at -= 1;
        older.five_hours = None;
        save_codex(&path, &older).unwrap();
        assert_eq!(saved(&path), Some(saved_live));
    }

    #[test]
    fn reads_a_split_report_before_an_incomplete_last_line() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("rollout-a.jsonl");
        let older = report("2026-12-12T15:00:00Z", 20);
        let newer = report("2026-12-12T16:00:00Z", 41);
        let padding = "x".repeat(2 * 64 * 1024 - 60);
        std::fs::write(
            &file,
            format!("{older}\n{newer}\n{padding}\n{{\"rate_limits\":"),
        )
        .unwrap();
        assert_eq!(
            from_codex_file(&file).unwrap().five_hours.unwrap().used,
            41.0
        );
    }

    #[test]
    fn continuation_requires_a_confirmed_upcoming_five_hour_reset() {
        let mut report = json!({"status":"rejected","rateLimitType":"five_hour","resetsAt":2000});
        assert_eq!(claude_reset(&report, 1000), Some(2000));
        assert_eq!(claude_reset(&report, 2000), None);
        report["status"] = json!("allowed_warning");
        assert_eq!(claude_reset(&report, 1000), None);
        let mut report =
            json!({"unifiedWindows":{"five_hour":{"status":"rejected","resetsAt":2000}}});
        assert_eq!(claude_reset(&report, 1000), Some(2000));
        report["unifiedWindows"]["seven_day"] = json!({"status":"rejected"});
        assert_eq!(claude_reset(&report, 1000), None);
        let mut snapshot =
            json!({"primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":2000}});
        let limits = codex_windows(&snapshot, 1000).unwrap();
        assert_eq!(limits.reset(1000), Some(2000));
        assert_eq!(limits.reset(1400), None);
        snapshot["secondary"] =
            json!({"usedPercent":100,"windowDurationMins":10080,"resetsAt":4000});
        assert_eq!(codex_windows(&snapshot, 1000).unwrap().reset(1000), None);
        assert_eq!(
            codex_reset(
                &json!({"message":"Authentication failed"}),
                &snapshot,
                "test"
            ),
            None
        );
    }

    #[test]
    fn limits_are_read_as_claude_code_and_codex_report_them() {
        let info: Value = serde_json::from_str(
            r#"{"status":"allowed","unifiedWindows":{
                "five_hour":{"utilization":0.54,"resetsAt":1797105600,"status":"allowed"},
                "seven_day":{"utilization":0.4,"resetsAt":1797166800,"status":"allowed"}}}"#,
        )
        .unwrap();
        let claude = from_claude(&info, 5).unwrap();
        assert_eq!(claude.five_hours.as_ref().unwrap().resets_at, 1797105600);
        assert!((claude.five_hours.unwrap().used - 54.0).abs() < 0.01);
        assert!((claude.week.unwrap().used - 40.0).abs() < 0.01);
        assert_eq!(from_claude(&Value::Null, 5), None);

        let root = tempfile::tempdir().unwrap();
        let day = root.path().join("2026").join("12").join("12");
        std::fs::create_dir_all(&day).unwrap();
        let file = day.join("rollout-a.jsonl");
        std::fs::write(
            &file,
            concat!(
                r#"{"timestamp":"2026-12-12T15:00:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":20.0,"window_minutes":300,"resets_at":100},"secondary":{"used_percent":5.0,"window_minutes":10080,"resets_at":200}}}}"#,
                "\n",
                r#"{"timestamp":"2026-12-12T16:00:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":100.0,"window_minutes":300,"resets_at":1797094587},"secondary":{"used_percent":16.0,"window_minutes":10080,"resets_at":1797681387}}}}"#,
                "\n",
                r#"{"timestamp":"2026-12-12T16:01:00.000Z","type":"event_msg","payload":{"type":"agent_message"}}"#,
                "\n"
            ),
        )
        .unwrap();
        assert_eq!(
            crate::agent_history::codex_files(root.path()),
            std::slice::from_ref(&file)
        );
        let codex = from_codex_file(&file).unwrap();
        assert_eq!(
            codex.five_hours,
            Some(Window {
                used: 100.0,
                resets_at: 1797094587
            })
        );
        assert_eq!(codex.week.unwrap().used, 16.0);
        assert_eq!(
            codex.seen_at,
            unix_time("2026-12-12T16:00:00.000Z").unwrap()
        );
        assert_eq!(unix_time("1970-01-01T00:01:00Z"), Some(60));
    }
}
