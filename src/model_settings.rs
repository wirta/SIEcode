// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::tool_servers::ToolServer;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::PathBuf;

/// Tokens kept free beside the prompt and the reply.
const RESERVE: u32 = 256;
const MAX_PROMPT: u32 = 512_000;
/// The most a reply gets when the user has not chosen a limit.
const MAX_REPLY: u32 = 32_768;

/// The address of a model server's OpenAI-compatible API, such as `http://127.0.0.1:8080/v1`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub base: String,
    /// A server the user gave the address of. Only such a server gets an API key.
    pub external: bool,
}

/// Whether an address is on this computer, the local network or a private VPN. Model servers
/// are reached over unencrypted HTTP, so no other address is contacted.
pub fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                // 100.64.0.0/10, which Tailscale gives its computers.
                || (first == 100 && (64..128).contains(&second))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_private(v4.into()),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

/// A server address as typed, in the one form it is saved and used in: `http://host:port/v1`.
/// What a host name stands for is checked when connecting.
pub fn server_address(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Enter the model server's address, such as http://192.168.0.10:8792/v1".into());
    }
    let full = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("http://{typed}")
    };
    let wrong = || format!("Not a server address: {typed}");
    let uri: ureq::http::Uri = full.parse().map_err(|_| wrong())?;
    match uri.scheme_str() {
        Some("http") => {}
        Some("https") => return Err("HTTPS servers are not supported yet; use http://".into()),
        _ => return Err(wrong()),
    }
    let authority = uri.authority().ok_or_else(wrong)?;
    if authority.host().is_empty() || authority.as_str().contains('@') || uri.query().is_some() {
        return Err(wrong());
    }
    let host = authority.host().trim_matches(['[', ']']);
    if host.parse().is_ok_and(|address| !is_private(address)) {
        return Err(format!(
            "{host} is not on your own network. SIECode sends the API key and source code unencrypted, so it connects only to local network and VPN addresses."
        ));
    }
    let path = match uri.path().trim_end_matches('/') {
        "" => "/v1",
        path => path,
    };
    let authority = authority.as_str().to_ascii_lowercase();
    Ok(format!("http://{authority}{path}"))
}

/// How the model picks its words, under the names a model server takes the values by. What is
/// not chosen is left to the server, which knows what suits its model.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Sampling {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f64>,
}

impl Sampling {
    fn validate(&self) -> Result<(), String> {
        for (name, value, most) in [
            ("Temperature", self.temperature, 2.0),
            ("Top-p", self.top_p, 1.0),
            ("Min-p", self.min_p, 1.0),
        ] {
            if value.is_some_and(|value| !(0.0..=most).contains(&value)) {
                return Err(format!("{name} must be between 0 and {most}"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelSettings {
    /// Use the server at `server_url`, which someone else runs, instead of a llama-server on
    /// this computer. Its API key is not a setting: see `credentials`.
    pub external: bool,
    pub server_url: String,
    /// The model chosen from those the external server offers; empty for its first one. Apart
    /// from `alias`, so a name meant for this computer's llama-server is never asked for there.
    pub external_model: String,
    /// The external server's context size in tokens; zero uses what the server reports.
    pub external_context: u32,
    /// What is asked of the external server.
    pub external_sampling: Sampling,
    /// Whether the external model takes images, once the server has said so.
    #[serde(skip)]
    pub external_images: bool,
    pub port: u16,
    pub alias: String,
    pub executable: PathBuf,
    pub model_file: PathBuf,
    pub projector: PathBuf,
    /// Token limits for this computer's llama-server. Zero is not chosen: llama-server then
    /// picks its context, and SIECode fits the others to it.
    pub server_context: u32,
    pub prompt_budget: u32,
    pub compact_percent: u8,
    pub max_tokens: u32,
    /// What is asked of this computer's llama-server.
    #[serde(flatten)]
    pub sampling: Sampling,
    /// Options the user adds to llama-server's command line, as typed.
    pub server_options: String,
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
    /// Ask every agent to report, at the end of each turn, what in SIECode slowed it down and
    /// what would help, for improving SIECode.
    pub debug_learning: bool,
    /// Programs whose tools every agent gets, each in the projects chosen for it.
    pub tool_servers: Vec<ToolServer>,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            external: false,
            server_url: String::new(),
            external_model: String::new(),
            external_context: 0,
            external_sampling: Sampling::default(),
            external_images: false,
            port: 8080,
            alias: String::new(),
            executable: PathBuf::new(),
            model_file: PathBuf::new(),
            projector: PathBuf::new(),
            server_context: 0,
            prompt_budget: 0,
            compact_percent: 80,
            max_tokens: 0,
            sampling: Sampling::default(),
            server_options: String::new(),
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
            debug_learning: false,
            tool_servers: Vec::new(),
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
                self.external = false;
            }
            Err(std::env::VarError::NotPresent) => {}
            Err(error) => return Err(error.to_string()),
        }
        if let Ok(url) = std::env::var("SIECODE_LLAMA_URL") {
            self.server_url = server_address(&url)?;
            self.external = true;
        }
        if let Ok(alias) = std::env::var("SIECODE_LLAMA_MODEL") {
            self.set_model_name(alias);
        }
        if let Some(executable) = std::env::var_os("SIECODE_LLAMA_SERVER") {
            self.executable = PathBuf::from(executable);
        }
        if let Some(model_file) = std::env::var_os("SIECODE_LLAMA_GGUF") {
            self.model_file = PathBuf::from(model_file);
        }
        if let Ok(options) = std::env::var("SIECODE_LLAMA_OPTIONS") {
            self.server_options = options;
        }
        if let Some(on) = std::env::var_os("SIECODE_DEBUG_LEARNING") {
            self.debug_learning = on != "0";
        }
        Ok(self)
    }

    /// Whether debug learning is on: in the saved settings, or SIECODE_DEBUG_LEARNING=1 for a
    /// script. Agents are told when they start, so it applies to agents started after a change.
    pub fn debug_learning() -> bool {
        Self::current().is_ok_and(|settings| settings.debug_learning)
    }

    /// The saved settings, with what the environment sets in their place.
    pub fn current() -> Result<Self, String> {
        Self::load()?.with_environment()
    }

    /// Whether a model is chosen that SIECode can start itself.
    pub fn can_start(&self) -> bool {
        !self.external
            && (!self.model_file.as_os_str().is_empty() || !self.hf_model.trim().is_empty())
    }

    /// Where the model answers.
    pub fn endpoint(&self) -> Endpoint {
        let base = if self.external {
            server_address(&self.server_url).unwrap_or_default()
        } else {
            format!("http://127.0.0.1:{}/v1", self.port)
        };
        Endpoint {
            base,
            external: self.external,
        }
    }

    /// The model chosen on the server the settings use; empty to take what it offers.
    pub fn model_name(&self) -> &str {
        if self.external {
            self.external_model.trim()
        } else {
            self.alias.trim()
        }
    }

    pub fn set_model_name(&mut self, name: String) {
        if self.external {
            self.external_model = name;
        } else {
            self.alias = name;
        }
    }

    /// How the server the settings use is asked to pick words.
    pub fn sampling(&self) -> &Sampling {
        if self.external {
            &self.external_sampling
        } else {
            &self.sampling
        }
    }

    pub fn vision(&self) -> bool {
        if self.external {
            self.external_images
        } else {
            !self.projector.as_os_str().is_empty()
        }
    }

    /// Whether the token limits depend on the context size the server reports.
    pub fn needs_context(&self) -> bool {
        if self.external {
            self.external_context == 0
        } else {
            self.server_context == 0 && (self.prompt_budget == 0 || self.max_tokens == 0)
        }
    }

    /// The settings with every token limit set. Limits the user has not chosen are fitted to
    /// the model's context: the reply gets up to a quarter of it and the prompt the rest. The
    /// limits chosen for this computer's llama-server are not used with an external server.
    pub fn fitted(&self, reported: Option<u32>) -> Result<Self, String> {
        let mut fitted = self.clone();
        if self.external {
            fitted.server_context = self.external_context;
            fitted.prompt_budget = 0;
            fitted.max_tokens = 0;
        }
        if fitted.prompt_budget == 0 || fitted.max_tokens == 0 {
            if fitted.server_context == 0 {
                fitted.server_context = reported.ok_or(
                    "The model server does not report its context size. Enter it in SETTINGS › LOCAL MODEL.",
                )?;
            }
            let context = fitted.server_context;
            if context < 2048 {
                return Err(format!(
                    "The model's context of {context} tokens is too small; it needs at least 2,048"
                ));
            }
            let room = context - RESERVE;
            if fitted.max_tokens == 0 {
                let left = room.saturating_sub(fitted.prompt_budget);
                fitted.max_tokens = (context / 4).min(MAX_REPLY).min(left);
            }
            if fitted.prompt_budget == 0 {
                let left = room.saturating_sub(fitted.max_tokens);
                fitted.prompt_budget = left.min(MAX_PROMPT);
            }
            if fitted.max_tokens == 0 || fitted.prompt_budget == 0 {
                return Err(format!(
                    "The chosen token limits leave no room in the model's context of {context} tokens"
                ));
            }
        }
        fitted.validate()?;
        Ok(fitted)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.external {
            server_address(&self.server_url)?;
        } else if self.port == 0 {
            return Err("Choose a nonzero port".into());
        }
        let needed =
            u64::from(self.prompt_budget) + u64::from(self.max_tokens) + u64::from(RESERVE);
        // An external server's limits come from its own context size: see `fitted`.
        if !self.external && self.server_context > 0 && needed > u64::from(self.server_context) {
            return Err(format!(
                "Prompt budget and generation tokens need {needed} tokens but the server context is {}",
                self.server_context
            ));
        }
        let budget = self.prompt_budget;
        if (!self.external && budget != 0 && !(512..=MAX_PROMPT).contains(&budget))
            || !(50..=95).contains(&self.compact_percent)
        {
            return Err(
                "Choose a prompt budget of 512–512,000 tokens and a compaction threshold of 50–95%"
                    .into(),
            );
        }
        self.sampling().validate()
    }

    /// Settings as saved. Up to 0.15.1 the external server had only a temperature, saved by
    /// itself; the step that moves it can go once nobody updates from those versions.
    fn read(saved: &[u8]) -> Result<Self, serde_json::Error> {
        let mut saved: serde_json::Value = serde_json::from_slice(saved)?;
        if let Some(temperature) = saved.get("external_temperature").cloned() {
            saved["external_sampling"]["temperature"] = temperature;
        }
        serde_json::from_value(saved)
    }

    pub fn load() -> Result<Self, String> {
        let path = settings_file()?;
        match std::fs::read(path) {
            Ok(bytes) => {
                let settings = Self::read(&bytes).map_err(|error| error.to_string())?;
                settings.validate()?;
                Ok(settings)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::from_environment(),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let text = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        crate::safe_save::save(&settings_file()?, &text).map_err(|error| error.to_string())
    }

    pub fn import_legacy(&mut self) -> Result<(), String> {
        let home = std::env::home_dir().ok_or("Your home folder is not known")?;
        let path = home.join(".sieforge/settings-v2.json");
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
            candidate.external = false;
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
        candidate.sampling.temperature = value["temperature"].as_f64();
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
}

/// SIECode's own folder in the user's local app data, for settings and images. Tests have
/// another, so they neither read nor change the user's.
pub fn app_folder() -> Result<PathBuf, String> {
    if cfg!(test) {
        return Ok(std::env::temp_dir().join("siecode-tests"));
    }
    data_folder().ok_or_else(|| "The folder for programs' data is not known".into())
}

#[cfg(windows)]
fn data_folder() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("SIECode"))
}

#[cfg(target_os = "macos")]
fn data_folder() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Application Support/SIECode"))
}

/// The user's data folder as the XDG base directories name it. A path that is not absolute is to
/// be ignored.
#[cfg(not(any(windows, target_os = "macos")))]
fn data_folder() -> Option<PathBuf> {
    let chosen = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let data = chosen
        .filter(|path| path.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".local/share")))?;
    Some(data.join("siecode"))
}

fn settings_file() -> Result<PathBuf, String> {
    Ok(app_folder()?.join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_address_is_kept_in_one_form_and_on_the_own_network() {
        for typed in [
            "192.168.0.10:8792",
            " http://192.168.0.10:8792/ ",
            "http://192.168.0.10:8792/v1/",
        ] {
            assert_eq!(
                server_address(typed).unwrap(),
                "http://192.168.0.10:8792/v1"
            );
        }
        for own in [
            "http://Desk-PC:80",
            "100.100.1.2:80",
            "[fd00::1]:80",
            "[::1]:80",
        ] {
            assert!(server_address(own).is_ok(), "{own}");
        }
        for wrong in [
            "",
            "8.8.8.8:80",
            "100.128.0.1:80",
            "[2001:4860:4860::8888]:80",
            "[::ffff:8.8.8.8]:80",
            "https://192.168.0.10/v1",
            "ftp://192.168.0.10",
            "http://user:secret@192.168.0.10",
            "http://192.168.0.10/v1?key=secret",
        ] {
            assert!(server_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_external_model_sets_the_token_limits() {
        let own = ModelSettings {
            server_context: 100_000,
            prompt_budget: 50_000,
            max_tokens: 10_000,
            sampling: Sampling {
                temperature: Some(0.6),
                ..Sampling::default()
            },
            ..ModelSettings::default()
        };
        let mut external = ModelSettings {
            external: true,
            server_url: "http://192.168.0.10:8792/v1".into(),
            ..own
        };
        let limits = |settings: &ModelSettings, reported| {
            let fitted = settings.fitted(reported).unwrap();
            (fitted.prompt_budget, fitted.max_tokens)
        };
        assert_eq!(limits(&external, Some(131_072)), (98_048, 32_768));
        assert_eq!(limits(&external, Some(8192)), (5888, 2048));
        assert_eq!(limits(&external, Some(2_000_000)), (512_000, 32_768));
        assert!(external.fitted(None).is_err());
        // This computer's temperature is not asked of another server.
        assert_eq!(external.sampling.temperature, Some(0.6));
        assert_eq!(external.sampling().temperature, None);
        assert!(external.fitted(Some(1000)).is_err());
        external.external_context = 8192;
        assert_eq!(limits(&external, Some(131_072)), (5888, 2048));
    }

    #[test]
    fn limits_not_chosen_fit_the_context_of_this_computers_server() {
        let limits = |context, prompt, reply, reported| {
            let settings = ModelSettings {
                server_context: context,
                prompt_budget: prompt,
                max_tokens: reply,
                ..ModelSettings::default()
            };
            settings
                .fitted(reported)
                .map(|fitted| (fitted.prompt_budget, fitted.max_tokens))
        };
        // Chosen limits stay as they are, and need nothing from the server.
        assert_eq!(limits(0, 50_000, 10_000, None), Ok((50_000, 10_000)));
        assert_eq!(limits(0, 0, 0, Some(40_000)), Ok((29_744, 10_000)));
        assert_eq!(limits(8192, 0, 0, Some(40_000)), Ok((5888, 2048)));
        assert_eq!(limits(8192, 7000, 0, None), Ok((7000, 936)));
        assert_eq!(limits(8192, 0, 4096, None), Ok((3840, 4096)));
        assert!(limits(8192, 8000, 0, None).is_err());
        assert!(limits(0, 0, 0, None).is_err());
        assert!(ModelSettings::default().validate().is_ok());
    }

    #[test]
    fn settings_saved_by_older_versions_still_load() {
        let old = ModelSettings::read(br#"{"port":9000, "temperature":0.6}"#).unwrap();
        assert_eq!(old.endpoint().base, "http://127.0.0.1:9000/v1");
        assert!(!old.endpoint().external);
        assert_eq!(old.sampling().temperature, Some(0.6));
        let old = br#"{"external":true, "external_temperature":0.4, "temperature":0.6}"#;
        let old = ModelSettings::read(old).unwrap();
        assert_eq!(old.sampling().temperature, Some(0.4));
        // Saving and loading again keeps both.
        let again = ModelSettings::read(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(again.external_sampling.temperature, Some(0.4));
        assert_eq!(again.sampling.temperature, Some(0.6));
    }

    #[test]
    fn a_choice_outside_its_range_is_refused() {
        let valid = |sampling| {
            let settings = ModelSettings {
                sampling,
                ..ModelSettings::default()
            };
            settings.validate().is_ok()
        };
        let chosen = |temperature, top_p, min_p| Sampling {
            temperature: Some(temperature),
            top_p: Some(top_p),
            top_k: Some(0),
            min_p: Some(min_p),
        };
        assert!(valid(chosen(2.0, 1.0, 0.0)));
        assert!(!valid(chosen(2.1, 1.0, 0.0)));
        assert!(!valid(chosen(1.0, 1.1, 0.0)));
        assert!(!valid(chosen(1.0, 1.0, -0.1)));
        assert!(!valid(chosen(f64::NAN, 1.0, 0.0)));
    }
}
