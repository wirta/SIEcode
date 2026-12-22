// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! How much of Claude Code's and Codex's usage limits is used: the five-hour window and the
//! week. Both are per account, so use outside SIECode counts too. Claude Code reports its limits
//! with every turn, so SIECode keeps the latest report; Codex writes them into its own session
//! files, so they are read from there.

use serde::{Deserialize, Serialize};
use serde_json::Value;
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
        let suffix = format!("-{thread}.jsonl");
        let file = newest_files(&sessions)
            .into_iter()
            .find(|file| file.to_string_lossy().ends_with(&suffix))?;
        from_codex_file(&file)?
    } else {
        codex_windows(snapshot, now)?
    };
    limits.reset(now)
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
    let Some(path) = claude_file() else {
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
    let text = std::fs::read_to_string(claude_file()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// The limits Codex last wrote, in its newest session file.
pub fn codex() -> Option<Limits> {
    let sessions = crate::agent_history::codex_home()?.join("sessions");
    newest_files(&sessions)
        .iter()
        .find_map(|file| from_codex_file(file))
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
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|line| {
        if !line.contains("\"rate_limits\"") {
            return None;
        }
        let entry: Value = serde_json::from_str(line).ok()?;
        let limits = &entry["payload"]["rate_limits"];
        let seen_at = entry["timestamp"]
            .as_str()
            .and_then(unix_time)
            .unwrap_or_else(now);
        codex_windows(limits, seen_at)
    })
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

/// The session files of the latest days, newest first. Codex keeps them as
/// sessions/year/month/day/*.jsonl.
fn newest_files(sessions: &Path) -> Vec<PathBuf> {
    let folders = |folder: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        found.sort();
        found.reverse();
        found
    };
    let mut days = Vec::new();
    'search: for year in folders(sessions) {
        for month in folders(&year) {
            for day in folders(&month) {
                days.push(day);
                if days.len() == 3 {
                    break 'search;
                }
            }
        }
    }
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = days
        .iter()
        .flat_map(|day| std::fs::read_dir(day).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    files.into_iter().map(|(_, path)| path).collect()
}

fn claude_file() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        crate::model_settings::app_folder()
            .ok()
            .map(|folder| folder.join("claude-limits.json"))
    }
    #[cfg(not(windows))]
    {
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

    #[test]
    fn continuation_requires_a_confirmed_upcoming_five_hour_reset() {
        use serde_json::json;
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
        assert_eq!(newest_files(root.path()), std::slice::from_ref(&file));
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
