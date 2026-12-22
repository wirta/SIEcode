// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelSettings {
    pub port: u16,
    pub alias: String,
    pub executable: PathBuf,
    pub model_file: PathBuf,
    pub projector: PathBuf,
    pub server_context: u32,
    pub prompt_budget: u32,
    pub compact_percent: u8,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    /// Zero keeps working until the model finishes.
    pub step_limit: u32,
    pub hf_model: String,
    /// Start llama-server when a task needs it and nothing answers.
    pub auto_start: bool,
    /// Whether the local agent may ask to run host commands at all. Each command still needs
    /// the user's permission or a rule saved for the project.
    pub commands: bool,
    /// Record everything SIECode and the agents say to each other, for analysing problems.
    pub trace: bool,
    /// Approve the agent's changes when each of its turns ends, instead of waiting for the
    /// user to review them.
    pub auto_approve: bool,
    /// The window's colour theme by its key; an unknown or empty key is the first theme.
    pub theme: String,
    /// The models chosen for Claude Code and Codex, by the names the agents list them under;
    /// empty for the agent's own default.
    pub claude_model: String,
    pub codex_model: String,
    /// The reasoning efforts chosen for Claude Code and Codex; empty for the agent's own
    /// default.
    pub claude_effort: String,
    pub codex_effort: String,
    /// Resume a conversation once after its agent's five-hour limit resets.
    pub claude_continue: bool,
    pub codex_continue: bool,
    /// Show the output of the commands Codex and the local agent run in the OUTPUT section
    /// too, not only in their steps.
    pub output_panel: bool,
    /// Ask every agent to report, at the end of each turn, what in SIECode slowed it down and
    /// what would help, for improving SIECode.
    pub debug_learning: bool,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            port: 8080,
            alias: String::new(),
            executable: PathBuf::new(),
            model_file: PathBuf::new(),
            projector: PathBuf::new(),
            server_context: 178_072,
            prompt_budget: 131_072,
            compact_percent: 80,
            max_tokens: 32_768,
            temperature: Some(0.6),
            step_limit: 0,
            hf_model: String::new(),
            auto_start: true,
            commands: true,
            trace: false,
            auto_approve: false,
            theme: String::new(),
            claude_model: String::new(),
            codex_model: String::new(),
            claude_effort: String::new(),
            codex_effort: String::new(),
            claude_continue: false,
            codex_continue: false,
            output_panel: false,
            debug_learning: false,
        }
    }
}

impl ModelSettings {
    pub fn from_environment() -> Result<Self, String> {
        Self::default().with_environment()
    }

    /// These settings with every SIECODE_LLAMA_* variable that is set taking their place. The
    /// command line uses it, so a script or test can point SIECode at another server.
    pub fn with_environment(mut self) -> Result<Self, String> {
        match std::env::var("SIECODE_LLAMA_PORT") {
            Ok(value) => {
                self.port = value
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or("SIECODE_LLAMA_PORT must be a valid nonzero port")?;
            }
            Err(std::env::VarError::NotPresent) => {}
            Err(error) => return Err(error.to_string()),
        }
        if let Ok(alias) = std::env::var("SIECODE_LLAMA_MODEL") {
            self.alias = alias;
        }
        if let Some(executable) = std::env::var_os("SIECODE_LLAMA_SERVER") {
            self.executable = PathBuf::from(executable);
        }
        if let Some(model_file) = std::env::var_os("SIECODE_LLAMA_GGUF") {
            self.model_file = PathBuf::from(model_file);
        }
        if let Some(on) = std::env::var_os("SIECODE_DEBUG_LEARNING") {
            self.debug_learning = on != "0";
        }
        Ok(self)
    }

    /// Whether debug learning is on: in the saved settings, or SIECODE_DEBUG_LEARNING=1 for a
    /// script. Agents are told when they start, so it applies to agents started after a change.
    pub fn debug_learning() -> bool {
        #[cfg(windows)]
        let settings = Self::load().and_then(Self::with_environment);
        #[cfg(not(windows))]
        let settings = Self::from_environment();
        settings.is_ok_and(|settings| settings.debug_learning)
    }

    /// Whether a model is chosen that SIECode can start itself.
    pub fn can_start(&self) -> bool {
        !self.model_file.as_os_str().is_empty() || !self.hf_model.trim().is_empty()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("Choose a nonzero port".into());
        }
        let needed = u64::from(self.prompt_budget) + u64::from(self.max_tokens) + 256;
        if self.server_context > 0 && needed > u64::from(self.server_context) {
            return Err(format!(
                "Prompt budget and generation tokens need {needed} tokens but the server context is {}",
                self.server_context
            ));
        }
        if !(512..=512_000).contains(&self.prompt_budget)
            || !(50..=95).contains(&self.compact_percent)
        {
            return Err(
                "Choose a prompt budget of 512–512,000 tokens and a compaction threshold of 50–95%"
                    .into(),
            );
        }
        if self
            .temperature
            .is_some_and(|value| !(0.0..=2.0).contains(&value))
        {
            return Err("Temperature must be between 0 and 2".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn load() -> Result<Self, String> {
        let path = settings_file()?;
        match std::fs::read(path) {
            Ok(bytes) => {
                let settings: Self =
                    serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
                settings.validate()?;
                Ok(settings)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::from_environment(),
            Err(error) => Err(error.to_string()),
        }
    }

    #[cfg(windows)]
    pub fn save(&self) -> Result<(), String> {
        use std::io::Write;
        self.validate()?;
        let path = settings_file()?;
        let parent = path.parent().ok_or("Settings directory missing")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let mut file =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        serde_json::to_writer_pretty(&mut file, self).map_err(|error| error.to_string())?;
        file.flush()
            .and_then(|_| file.as_file().sync_all())
            .map_err(|error| error.to_string())?;
        file.persist(path).map_err(|error| error.to_string())?;
        Ok(())
    }

    #[cfg(windows)]
    pub fn import_legacy(&mut self) -> Result<(), String> {
        let home =
            std::env::var_os("USERPROFILE").ok_or("Windows user profile directory missing")?;
        let path = PathBuf::from(home).join(".sieforge/settings-v2.json");
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        let mut candidate = self.clone();
        if let Some(endpoint) = value["endpoint"].as_str() {
            let authority = endpoint
                .strip_prefix("http://")
                .and_then(|uri| uri.split('/').next())
                .ok_or("The old setting does not use a local HTTP endpoint")?;
            let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "80"));
            if !matches!(host, "127.0.0.1" | "localhost") {
                return Err("Only loopback endpoints can be imported".into());
            }
            candidate.port = port.parse().map_err(|_| "Invalid legacy model port")?;
        }
        if let Some(alias) = value["model"].as_str() {
            candidate.alias = alias.into();
        }
        if let Some(path) = value["llama_exe"].as_str() {
            candidate.executable = path.into();
        }
        if let Some(model) = value["hf_model"].as_str() {
            candidate.hf_model = model.into();
        }
        if let Some(start) = value["manage_model"].as_bool() {
            candidate.auto_start = start;
        }
        if let Some(limit) = value["iteration_limit"]
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
        {
            candidate.step_limit = limit;
        }
        if let Some(path) = value["mmproj"].as_str() {
            candidate.projector = path.into();
        }
        if let Some(value) = value["server_context"]
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
        {
            candidate.server_context = value;
        }
        if let Some(value) = value["max_tokens"]
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
        {
            candidate.max_tokens = value;
        }
        if let Some(budget) = value["context_budget"]
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
        {
            candidate.prompt_budget = budget;
        }
        if let Some(threshold) = value["compact_threshold"].as_f64() {
            candidate.compact_percent = (threshold * 100.0).round() as u8;
        }
        candidate.temperature = value["temperature"].as_f64();
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
}

/// SIECode's own folder in the user's local app data, for settings and pasted images.
#[cfg(windows)]
pub fn app_folder() -> Result<PathBuf, String> {
    let path =
        std::env::var_os("LOCALAPPDATA").ok_or("Windows local app-data directory missing")?;
    Ok(PathBuf::from(path).join("SIECode"))
}

#[cfg(windows)]
fn settings_file() -> Result<PathBuf, String> {
    Ok(app_folder()?.join("settings.json"))
}
