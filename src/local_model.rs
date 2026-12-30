// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(windows)]
use crate::agent_process::{Job, hidden};
use crate::model_settings::{Endpoint, ModelSettings, is_private};
use crate::permissions::{Permission, Request};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

/// What a running task reports to its caller.
pub enum Progress<'a> {
    /// Streamed text of the current reply.
    Delta(&'a str),
    /// A finished text that precedes tool calls.
    Message(&'a str),
    /// An instruction the user added during the run was accepted.
    Steered(&'a str),
    Action {
        name: &'a str,
        reference: &'a str,
        arguments: &'a Value,
    },
    Failed(&'a str),
    /// What the last action returned to the model.
    Result(&'a str),
    Activity(&'a str),
    /// Raw command output.
    Output(&'a str),
    Context {
        tokens: usize,
        budget: usize,
        compactions: usize,
    },
    Compacted(usize),
    Generated {
        tokens: usize,
        seconds: f64,
    },
    /// Project files changed.
    Edited,
}

/// Everything one agent task needs from its caller.
pub struct Run<'a> {
    pub cancelled: &'a AtomicBool,
    pub client: &'a ureq::Agent,
    pub images: &'a [std::path::PathBuf],
    pub settings: &'a ModelSettings,
    /// The caller started the server, so a refused connection means it is still starting.
    pub starting: bool,
    /// Instructions the user adds while the task runs.
    pub steering: &'a Mutex<Vec<String>>,
    #[cfg(windows)]
    pub processes: &'a crate::processes::Processes,
    pub report: &'a dyn Fn(Progress<'_>),
    pub approval: &'a dyn Fn(Request<'_>) -> Permission,
    /// The window's terminals. None where there is no window.
    #[cfg(windows)]
    pub terminals: Option<&'a dyn crate::terminal::agents::Window>,
}

impl Run<'_> {
    pub fn interrupted(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
            || !self.steering.lock().expect("steering lock").is_empty()
    }
}

#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    pub reasoning: String,
    pub calls: Vec<Value>,
    pub prompt_tokens: usize,
    pub output_tokens: usize,
    pub truncated: bool,
}

#[cfg(windows)]
const SERVER_LOG_LIMIT: usize = 64 * 1024;

#[cfg(windows)]
pub struct Server {
    child: std::process::Child,
    output: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
    /// The server ends with SIECode, even when SIECode does not end cleanly.
    _job: Option<Job>,
}

#[cfg(windows)]
impl Server {
    pub fn status(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    pub fn output(&self) -> String {
        let output = self.output.lock().expect("server output lock");
        let (first, second) = output.as_slices();
        let bytes = [first, second].concat();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn stop(&mut self) -> std::io::Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
            self.child.wait()?;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// The options SIECode always starts llama-server with. They save memory and keep answers quick;
/// how the model picks its words is left to the model and the user.
#[cfg(windows)]
pub const SERVER_OPTIONS: &str = "--parallel 1 --jinja --flash-attn on \
    --cache-type-k q8_0 --cache-ram 2048 --ctx-checkpoints 4 --batch-size 1024 \
    --ubatch-size 512 --reasoning off";

#[cfg(windows)]
fn server_command(settings: &ModelSettings) -> Result<std::process::Command, String> {
    use std::os::windows::process::CommandExt;

    settings.validate()?;
    let program = if settings.executable.as_os_str().is_empty() {
        crate::executable("llama-server", Some("SIECODE_LLAMA_SERVER"))?
    } else if settings.executable.is_absolute() && crate::is_executable(&settings.executable) {
        settings.executable.clone()
    } else {
        return Err("Choose an absolute path to the llama-server executable".into());
    };
    let mut command = std::process::Command::new(&program);
    if settings.model_file.as_os_str().is_empty() && !settings.hf_model.trim().is_empty() {
        command.args(["-hf", settings.hf_model.trim()]);
    } else if settings.model_file.is_absolute() && settings.model_file.is_file() {
        command.arg("--model").arg(&settings.model_file);
    } else {
        return Err("Choose a local GGUF model or a Hugging Face model in Settings".into());
    }
    if !settings.alias.trim().is_empty() {
        command.args(["--alias", settings.alias.trim()]);
    }
    if settings.server_context > 0 {
        let context = settings.server_context.to_string();
        command.args(["--ctx-size", &context, "--fit", "on", "--fit-ctx", &context]);
        command.args(["--fit-target", "384"]);
    }
    command.args(SERVER_OPTIONS.split_whitespace());
    let help = server_help(&program);
    let turbo = help.contains("turbo3");
    command.args(["--cache-type-v", if turbo { "turbo3" } else { "q8_0" }]);
    // Read the whole model into memory. Newer servers have another option for it and refuse
    // to start with the old one.
    if help.contains("--load-mode") {
        command.args(["--load-mode", "none"]);
    } else {
        command.arg("--no-mmap");
    }
    if settings.projector.as_os_str().is_empty() {
        command.arg("--no-mmproj");
    } else {
        if !settings.projector.is_absolute() || !settings.projector.is_file() {
            return Err("Choose the absolute path of a local multimodal projector".into());
        }
        command.arg("--mmproj").arg(&settings.projector);
    }
    // llama-server uses the last of an option given twice: the user's choice comes after
    // SIECode's own, and the address where SIECode looks for the server after both.
    command.raw_arg(&settings.server_options);
    command.args(["--host", "127.0.0.1", "--port", &settings.port.to_string()]);
    Ok(command)
}

#[cfg(windows)]
pub fn start_server(settings: &ModelSettings) -> Result<Server, String> {
    use std::process::Stdio;

    let mut child = hidden(&mut server_command(settings)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start llama-server: {error}"))?;
    let output = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    collect_server_log(
        child.stdout.take().expect("model stdout pipe"),
        output.clone(),
    );
    collect_server_log(
        child.stderr.take().expect("model stderr pipe"),
        output.clone(),
    );
    let job = Job::attach(&child).ok();
    Ok(Server {
        child,
        output,
        _job: job,
    })
}

/// Start the model with the saved settings and keep it running until SIECode is stopped,
/// so that several tasks share one loaded model.
#[cfg(windows)]
pub fn serve(settings: &ModelSettings) -> Result<(), String> {
    if settings.external {
        return Err(format!(
            "The settings use the model server at {}. SIECode does not start that one.",
            settings.server_url
        ));
    }
    match check(&settings.endpoint(), None) {
        Ok(models) => {
            let names: Vec<_> = models.into_iter().map(|model| model.id).collect();
            return Err(format!(
                "A model server already answers on port {}: {}",
                settings.port,
                names.join(", ")
            ));
        }
        Err(Problem::Unreachable(_)) => {}
        Err(problem) => return Err(problem.to_string()),
    }
    if !settings.can_start() {
        return Err("Choose a GGUF file or a Hugging Face model in Settings first".into());
    }
    let mut server = start_server(settings)?;
    eprintln!("Starting llama-server on port {}", settings.port);
    let mut ready = false;
    loop {
        if let Some(status) = server.status().map_err(|error| error.to_string())? {
            let log = server.output();
            let tail: Vec<&str> = log.lines().rev().take(20).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!(
                "llama-server ended ({status}):\n{}",
                tail.join("\n")
            ));
        }
        if !ready && check(&settings.endpoint(), None).is_ok() {
            println!(
                "Model ready at http://127.0.0.1:{}/v1. Stop it with Ctrl+C.",
                settings.port
            );
            ready = true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// What the executable itself says it supports, in lower case; a file name does not prove it.
#[cfg(windows)]
fn server_help(program: &std::path::Path) -> String {
    hidden(&mut std::process::Command::new(program))
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .output()
        .map(|help| {
            let text = [help.stdout, help.stderr].concat();
            String::from_utf8_lossy(&text).to_lowercase()
        })
        .unwrap_or_default()
}

#[cfg(windows)]
fn collect_server_log(
    mut stream: impl Read + Send + 'static,
    output: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
) {
    std::thread::spawn(move || {
        let mut bytes = [0; 4096];
        loop {
            match stream.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => {
                    let mut output = output.lock().expect("server output lock");
                    let discard = output
                        .len()
                        .saturating_add(count)
                        .saturating_sub(SERVER_LOG_LIMIT);
                    output.drain(..discard);
                    output.extend(&bytes[..count]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
}

pub fn client() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        // A long local generation is normal. Only connecting and the first byte are bounded.
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(1800)))
        .build();
    agent(config)
}

fn agent(config: ureq::config::Config) -> ureq::Agent {
    let connector = ureq::unversioned::transport::DefaultConnector::default();
    ureq::Agent::with_parts(config, connector, PrivateResolver::default())
}

/// Resolves names to private addresses only. The check is here because a name says nothing
/// about where it leads until it is looked up.
#[derive(Debug, Default)]
struct PrivateResolver(DefaultResolver);

impl Resolver for PrivateResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.0.resolve(uri, config, timeout)?;
        let mut private = self.empty();
        for address in found.iter().filter(|address| is_private(address.ip())) {
            private.push(*address);
        }
        if private.is_empty() {
            let host = uri.host().unwrap_or_default();
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{host} is not on your own network"),
            )));
        }
        Ok(private)
    }
}

/// The API key of an external server: SIECODE_LLAMA_API_KEY for scripts, or the saved one.
fn api_key(endpoint: &Endpoint) -> Result<Option<String>, String> {
    if !endpoint.external {
        return Ok(None);
    }
    if let Ok(key) = std::env::var("SIECODE_LLAMA_API_KEY") {
        return Ok(Some(key.trim().to_owned()).filter(|key| !key.is_empty()));
    }
    #[cfg(windows)]
    return crate::credentials::read(&endpoint.base);
    #[cfg(not(windows))]
    Ok(None)
}

fn authorized<B>(request: ureq::RequestBuilder<B>, key: Option<&str>) -> ureq::RequestBuilder<B> {
    match key {
        Some(key) => request.header("Authorization", format!("Bearer {key}")),
        None => request,
    }
}

/// A model a server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    /// The context size the server runs it with, if it says so.
    pub context: Option<u32>,
    /// A server that does not say whether the model takes images is given them.
    pub images: bool,
}

/// Why a server cannot be used now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    Unreachable(String),
    /// The server wants an API key, or another one.
    Key,
    Loading,
    Other(String),
}

const KEY_REFUSED: &str =
    "The model server did not accept the API key. Enter it again in SETTINGS › LOCAL MODEL.";

impl std::fmt::Display for Problem {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(text) | Self::Other(text) => out.write_str(text),
            Self::Key => out.write_str(KEY_REFUSED),
            Self::Loading => out.write_str("The model server is still loading its model."),
        }
    }
}

fn problem(base: &str, error: &ureq::Error) -> Problem {
    match error {
        ureq::Error::StatusCode(401 | 403) => Problem::Key,
        ureq::Error::StatusCode(503) => Problem::Loading,
        ureq::Error::StatusCode(_) => Problem::Other(format!(
            "The server at {base} did not list its models ({error})"
        )),
        _ => Problem::Unreachable(format!("No model server answered at {base} ({error})")),
    }
}

/// Read a server's model list. Servers name the context size differently; the size a model was
/// trained with (`n_ctx_train`) is not the one it runs with, so it is left out.
fn listed(body: &Value) -> Option<Vec<Model>> {
    let context = |model: &Value| {
        [
            "/context_length",
            "/max_model_len",
            "/meta/n_ctx",
            "/meta/context",
        ]
        .iter()
        .find_map(|field| model.pointer(field)?.as_u64())
        .and_then(|tokens| u32::try_from(tokens).ok())
        .filter(|tokens| *tokens > 0)
    };
    let models = body["data"].as_array()?.iter().filter_map(|model| {
        let inputs = model.pointer("/architecture/input_modalities");
        Some(Model {
            id: model["id"].as_str()?.to_owned(),
            context: context(model),
            images: inputs
                .and_then(Value::as_array)
                .is_none_or(|inputs| inputs.iter().any(|input| input == "image")),
        })
    });
    Some(models.collect())
}

/// A client for questions a server answers at once.
fn quick() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(2)))
        .build();
    agent(config)
}

/// llama-server names the context it runs with in its properties, not in every version's model
/// list. They describe one model, so they say nothing when the server offers several. `key` is
/// one to try instead of the saved one.
pub fn with_context(mut models: Vec<Model>, endpoint: &Endpoint, key: Option<&str>) -> Vec<Model> {
    if let [model] = models.as_mut_slice()
        && model.context.is_none()
    {
        let server = endpoint.base.trim_end_matches("/v1");
        let key = key
            .map(str::to_owned)
            .or_else(|| api_key(endpoint).ok().flatten());
        model.context = authorized(quick().get(format!("{server}/props")), key.as_deref())
            .call()
            .ok()
            .and_then(|mut response| {
                let body = response.body_mut().with_config().limit(4 * 1024 * 1024);
                body.read_json::<Value>().ok()
            })
            .and_then(|body| body.pointer("/default_generation_settings/n_ctx")?.as_u64())
            .and_then(|tokens| u32::try_from(tokens).ok())
            .filter(|tokens| *tokens > 0);
    }
    models
}

/// The models of the server that answers now, whoever started it. `key` is one to try instead
/// of the saved one.
#[cfg(windows)]
pub fn check(endpoint: &Endpoint, key: Option<&str>) -> Result<Vec<Model>, Problem> {
    let base = &endpoint.base;
    let saved = match key {
        Some(_) => None,
        None => api_key(endpoint).map_err(Problem::Other)?,
    };
    let request = quick().get(format!("{base}/models"));
    let body = authorized(request, key.or(saved.as_deref()))
        .call()
        .map_err(|error| problem(base, &error))?
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json::<Value>();
    body.ok()
        .as_ref()
        .and_then(listed)
        .ok_or_else(|| Problem::Other(format!("The server at {base} did not list its models")))
}

/// Wait for blocking work on its own thread and return at once when the user stops.
/// Closing a socket does not reliably wake a blocked read on Windows while the server
/// is silent. An abandoned thread ends when the server closes its side.
fn interruptible<T: Send + 'static>(
    run: &Run<'_>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || send.send(work()));
    next(run, &receive)?.ok_or_else(|| "The model request ended unexpectedly".into())
}

/// The next value, or `None` once the sender has finished.
fn next<T>(run: &Run<'_>, receive: &mpsc::Receiver<T>) -> Result<Option<T>, String> {
    loop {
        check_cancelled(run)?;
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(value) => return Ok(Some(value)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

/// Wait while a starting server loads its weights, then find the model to use.
pub fn wait_for_model(run: &Run<'_>) -> Result<Model, String> {
    let endpoint = run.settings.endpoint();
    let key = api_key(&endpoint)?;
    let url = format!("{}/models", endpoint.base);
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut announced = false;
    let models = loop {
        let request = authorized(run.client.get(&url), key.as_deref());
        match interruptible(run, move || request.call())? {
            Ok(mut response) => {
                break response
                    .body_mut()
                    .with_config()
                    .limit(1024 * 1024)
                    .read_json::<Value>()
                    .map_err(http_error)?;
            }
            Err(error) => {
                let problem = problem(&endpoint.base, &error);
                let waits = match problem {
                    Problem::Key => false,
                    Problem::Loading => true,
                    Problem::Unreachable(_) | Problem::Other(_) => run.starting,
                };
                if !waits || Instant::now() >= deadline {
                    return Err(match problem {
                        Problem::Unreachable(text) if !endpoint.external => {
                            format!("{text}. Start the model and try again.")
                        }
                        problem => problem.to_string(),
                    });
                }
                if !announced {
                    (run.report)(Progress::Activity("Waiting for the model to load"));
                    announced = true;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    let mut models = listed(&models).unwrap_or_default();
    if run.settings.needs_context() {
        models = interruptible(run, move || with_context(models, &endpoint, key.as_deref()))?;
    }
    let model = choose(models, run.settings)?;
    let wanted = run.settings.model_name();
    if !wanted.is_empty() && model.id != wanted {
        let note = format!("The server does not offer {wanted}; using {}", model.id);
        (run.report)(Progress::Activity(&note));
    }
    Ok(model)
}

/// The model the settings name, or the server's first. An external server may have loaded
/// another model since one was chosen, and then its first is used. llama-server answers to any
/// name, so its alias is not checked.
pub fn choose(models: Vec<Model>, settings: &ModelSettings) -> Result<Model, String> {
    let name = settings.model_name();
    if let Some(model) = models.iter().find(|model| model.id == name) {
        return Ok(model.clone());
    }
    if !name.is_empty() && !settings.external {
        return Ok(Model {
            id: name.into(),
            context: models.first().and_then(|model| model.context),
            images: true,
        });
    }
    let first = models.into_iter().next();
    first.ok_or_else(|| "The model server has no model loaded".into())
}

/// The settings with token limits for the model, asking an external server for its context.
#[cfg(windows)]
pub fn fitted(settings: &ModelSettings) -> Result<ModelSettings, String> {
    if !settings.needs_context() {
        return settings.fitted(None);
    }
    let endpoint = settings.endpoint();
    let models = check(&endpoint, None).map_err(|problem| problem.to_string())?;
    let models = with_context(models, &endpoint, api_key(&endpoint)?.as_deref());
    settings.fitted(choose(models, settings)?.context)
}

pub fn complete(
    model: &str,
    messages: &[Value],
    tools: &Value,
    run: &Run<'_>,
) -> Result<Reply, String> {
    let settings = run.settings;
    let mut payload = json!({
        "model":model, "messages":messages, "tools":tools, "tool_choice":"auto",
        "stream":true, "stream_options":{"include_usage":true}, "cache_prompt":true
    });
    if settings.max_tokens > 0 {
        payload["max_tokens"] = json!(settings.max_tokens);
    }
    if let Value::Object(sampling) = json!(settings.sampling()) {
        let payload = payload.as_object_mut().expect("payload object");
        payload.extend(sampling);
    }
    // Qwen 3.6 otherwise rewrites earlier turns and invalidates the prompt cache.
    let family = if settings.external {
        model.to_owned()
    } else {
        format!(
            "{model} {} {}",
            settings.hf_model,
            settings.model_file.display()
        )
    };
    if family.to_lowercase().contains("qwen3.6-") {
        payload["chat_template_kwargs"] = json!({"preserve_thinking":true});
    }
    let endpoint = settings.endpoint();
    let request = run
        .client
        .post(format!("{}/chat/completions", endpoint.base));
    let request = authorized(request, api_key(&endpoint)?.as_deref());
    let mut response =
        interruptible(run, move || request.send_json(&payload))?.map_err(http_error)?;
    let streamed = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let reply = if streamed {
        read_stream(response.into_body().into_reader(), run)
    } else {
        let body = interruptible(run, move || {
            response
                .body_mut()
                .with_config()
                .limit(16 * 1024 * 1024)
                .read_json::<Value>()
        })?
        .map_err(http_error)?;
        let choice = &body["choices"][0];
        let mut stream = StreamReply::default();
        stream.add(&json!({
            "usage":body["usage"],
            "choices":[{"delta":choice["message"], "finish_reason":choice["finish_reason"]}]
        }))?;
        stream.finish()
    };
    check_cancelled(run)?;
    reply
}

/// An attached image, checked and read.
pub struct Image {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// Read the images attached to a message: up to four PNG, JPEG or BMP files of at most
/// 16 MiB together and 4K pixels each.
pub fn read_images(paths: &[std::path::PathBuf]) -> Result<Vec<Image>, String> {
    use image::ImageFormat::{Bmp, Jpeg, Png};
    const LIMIT: u64 = 16 * 1024 * 1024;
    if paths.len() > 4 {
        return Err("Attach up to four images per message".into());
    }
    let mut remaining = LIMIT;
    let mut images = Vec::new();
    for path in paths {
        let file =
            std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if !file
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err("An attachment must be a regular file".into());
        }
        let mut bytes = Vec::new();
        file.take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > remaining {
            return Err("Attachments exceed 16 MiB in total".into());
        }
        remaining -= bytes.len() as u64;
        let format = image::guess_format(&bytes).map_err(|error| error.to_string())?;
        let mime = match format {
            Png => "image/png",
            Jpeg => "image/jpeg",
            Bmp => "image/bmp",
            _ => return Err("Attach PNG, JPEG, or BMP images".into()),
        };
        let reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
        let (width, height) = reader
            .into_dimensions()
            .map_err(|error| error.to_string())?;
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || u64::from(width) * u64::from(height) > 3840 * 2160
        {
            return Err("Attachment dimensions exceed the supported image size".into());
        }
        images.push(Image { mime, bytes });
    }
    Ok(images)
}

pub fn image_message(prompt: &str, paths: &[std::path::PathBuf]) -> Result<Value, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    if paths.is_empty() {
        return Ok(json!(prompt));
    }
    let mut parts = vec![json!({"type":"text", "text":prompt})];
    for image in read_images(paths)? {
        let url = format!(
            "data:{};base64,{}",
            image.mime,
            STANDARD.encode(image.bytes)
        );
        parts.push(json!({"type":"image_url", "image_url":{"url":url}}));
    }
    Ok(json!(parts))
}

pub fn check_cancelled(run: &Run<'_>) -> Result<(), String> {
    if run.cancelled.load(Ordering::Acquire) {
        Err("Local model request cancelled.".into())
    } else {
        Ok(())
    }
}

#[derive(Default)]
struct ToolDelta {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct StreamReply {
    reply: Reply,
    tools: std::collections::BTreeMap<u64, ToolDelta>,
    finish: Option<String>,
}

impl StreamReply {
    fn add(&mut self, event: &Value) -> Result<(), String> {
        if let Some(error) = event.get("error").filter(|error| !error.is_null()) {
            let text = error["message"]
                .as_str()
                .map_or_else(|| error.to_string(), str::to_owned);
            return Err(format!("Model server: {text}"));
        }
        if let Some(tokens) = event["usage"]["prompt_tokens"].as_u64() {
            self.reply.prompt_tokens = tokens as usize;
        }
        if let Some(tokens) = event["usage"]["completion_tokens"].as_u64() {
            self.reply.output_tokens = tokens as usize;
        }
        let choice = &event["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.into());
        }
        let delta = &choice["delta"];
        self.reply
            .text
            .push_str(delta["content"].as_str().unwrap_or_default());
        self.reply
            .reasoning
            .push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        for (position, call) in delta["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let index = call["index"].as_u64().unwrap_or(position as u64);
            if index > 1024 {
                return Err("The model server sent an unsupported tool call index".into());
            }
            let tool = self.tools.entry(index).or_default();
            let function = &call["function"];
            tool.id.push_str(call["id"].as_str().unwrap_or_default());
            tool.name
                .push_str(function["name"].as_str().unwrap_or_default());
            tool.arguments
                .push_str(function["arguments"].as_str().unwrap_or_default());
        }
        Ok(())
    }

    /// Tool calls run only when the server confirms that the reply is complete.
    fn finish(mut self) -> Result<Reply, String> {
        let finish = self.finish.as_deref();
        self.reply.truncated = finish == Some("length");
        let mut ids = std::collections::HashSet::new();
        for tool in self.tools.into_values() {
            if !self.reply.truncated
                && (tool.id.is_empty() || tool.name.is_empty() || !ids.insert(tool.id.clone()))
            {
                return Err(
                    "The model server sent an incomplete tool call. Nothing was executed.".into(),
                );
            }
            self.reply.calls.push(json!({
                "type":"function", "id":tool.id,
                "function":{"name":tool.name, "arguments":tool.arguments}
            }));
        }
        let complete = match finish {
            Some("length") => true,
            Some("tool_calls") => !self.reply.calls.is_empty(),
            Some("stop") => self.reply.calls.is_empty() && !self.reply.text.trim().is_empty(),
            _ => false,
        };
        if complete {
            Ok(self.reply)
        } else {
            Err(
                "The model server returned an incomplete or empty reply. Nothing was executed."
                    .into(),
            )
        }
    }
}

fn read_stream(reader: impl Read + Send + 'static, run: &Run<'_>) -> Result<Reply, String> {
    // Every token arrives in its own event, so the wire is far larger than the text.
    const LIMIT: u64 = 256 * 1024 * 1024;
    let mut stream = StreamReply::default();
    let (send, receive) = mpsc::sync_channel(256);
    std::thread::spawn(move || {
        for line in BufReader::new(reader.take(LIMIT)).lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    while let Some(line) = next(run, &receive)? {
        let line = line.map_err(|error| format!("Model server stream: {error}"))?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let event: Value = serde_json::from_str(data)
            .map_err(|error| format!("Invalid model server stream event: {error}"))?;
        let before = stream.reply.text.len();
        stream.add(&event)?;
        if stream.reply.text.len() > before {
            (run.report)(Progress::Delta(&stream.reply.text[before..]));
        }
    }
    stream.finish()
}

fn http_error(error: ureq::Error) -> String {
    if matches!(error, ureq::Error::StatusCode(401 | 403)) {
        return KEY_REFUSED.into();
    }
    format!("Model server: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_settings::Sampling;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn tool_calls_need_a_confirmed_finish() {
        let events = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Looking.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"id1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]}}]}\n\n",
        );
        let read = |finish: &str| {
            let end = format!(
                "data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":{finish}}}]}}\n\ndata: [DONE]\n\n"
            );
            let settings = ModelSettings::default();
            read_stream(
                std::io::Cursor::new(format!("{events}{end}")),
                &Run {
                    cancelled: &AtomicBool::new(false),
                    client: &client(),
                    images: &[],
                    settings: &settings,
                    starting: false,
                    steering: &Mutex::default(),
                    #[cfg(windows)]
                    processes: &Default::default(),
                    report: &|_| {},
                    terminals: None,
                    approval: &|_| Permission::Deny,
                },
            )
        };
        let reply = read("\"tool_calls\"").unwrap();
        assert_eq!(reply.text, "Looking.");
        assert_eq!(
            reply.calls[0]["function"]["arguments"],
            r#"{"path":"a.rs"}"#
        );
        assert!(read("null").is_err());
        assert!(read("\"stop\"").is_err());
        assert!(read("\"length\"").unwrap().truncated);
    }

    #[test]
    fn image_attachment_is_encoded_as_a_local_model_content_part() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.png");
        image::RgbImage::new(1, 1).save(&path).unwrap();
        let content = image_message("describe", &[path]).unwrap();
        assert_eq!(content[0]["text"], "describe");
        assert!(
            content[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
    }

    /// Answers each request with the next reply and returns the requests.
    #[cfg(windows)]
    fn scripted(replies: Vec<(u16, Value)>) -> (Endpoint, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint {
            base: format!("http://{}/v1", listener.local_addr().unwrap()),
            external: true,
        };
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(socket);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let line = line.to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                head.push_str(&String::from_utf8(sent).unwrap());
                let body = body.to_string();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                requests.push(head);
            }
            requests
        });
        (endpoint, server)
    }

    #[cfg(windows)]
    #[test]
    fn an_external_server_gets_its_saved_key_and_tells_its_context() {
        let models = json!({"data":[{"id":"big", "context_length":131_072,
            "architecture":{"input_modalities":["text"]}}]});
        let answer = json!({"choices":[{"message":{"content":"Hi"}, "finish_reason":"stop"}]});
        let (endpoint, server) = scripted(vec![
            (200, models.clone()),
            (200, answer),
            (200, models),
            (401, json!({})),
            (401, json!({})),
        ]);
        let settings = ModelSettings {
            external: true,
            server_url: endpoint.base.clone(),
            external_sampling: Sampling {
                top_p: Some(0.9),
                top_k: Some(40),
                ..Default::default()
            },
            ..Default::default()
        };
        let run = Run {
            cancelled: &AtomicBool::new(false),
            client: &client(),
            images: &[],
            settings: &settings,
            starting: false,
            steering: &Mutex::default(),
            processes: &Default::default(),
            report: &|_| {},
            terminals: None,
            approval: &|_| Permission::Deny,
        };
        crate::credentials::write(&endpoint.base, "saved-key").unwrap();
        let model = wait_for_model(&run);
        let reply = complete("big", &[], &json!([]), &run);
        let own = Endpoint {
            external: false,
            ..endpoint.clone()
        };
        let keyless = check(&own, None);
        let refused = check(&endpoint, Some("typed-key"));
        let stopped = wait_for_model(&run);
        crate::credentials::delete(&endpoint.base).unwrap();
        let requests = server.join().unwrap();

        let model = model.unwrap();
        assert_eq!((model.context, model.images), (Some(131_072), false));
        assert_eq!(reply.unwrap().text, "Hi");
        assert!(keyless.is_ok());
        assert_eq!(refused, Err(Problem::Key));
        assert_eq!(stopped.unwrap_err(), KEY_REFUSED);
        let sent = |index: usize, key: &str| {
            requests[index].contains(&format!("authorization: bearer {key}\r\n"))
        };
        assert!(sent(0, "saved-key") && sent(1, "saved-key") && sent(4, "saved-key"));
        // The server decides what the user has not chosen.
        assert!(requests[1].contains("\"top_p\": 0.9") && requests[1].contains("\"top_k\": 40"));
        assert!(!requests[1].contains("temperature") && !requests[1].contains("min_p"));
        // llama-server on this computer never gets a key.
        assert!(!requests[2].contains("authorization"));
        assert!(sent(3, "typed-key"));
    }

    #[cfg(windows)]
    #[test]
    fn only_the_user_decides_how_the_model_picks_words() {
        let folder = tempfile::tempdir().unwrap();
        let model_file = folder.path().join("model.gguf");
        std::fs::write(&model_file, "").unwrap();
        let mut settings = ModelSettings {
            executable: std::env::current_exe().unwrap(),
            model_file,
            ..Default::default()
        };
        let line = |settings: &ModelSettings| {
            let command = server_command(settings).unwrap();
            let words: Vec<_> = command
                .get_args()
                .map(|word| word.to_string_lossy())
                .collect();
            words.join(" ")
        };
        let plain = line(&settings);
        for option in ["--temp", "--top-p", "--top-k", "--min-p"] {
            assert!(!plain.contains(option), "{plain}");
        }
        assert!(plain.contains("--cache-ram 2048"));
        // The user's options are passed as typed, after SIECode's own and before the address.
        settings.server_options = r#"--cache-ram 0 --slot-save-path "C:\my slots""#.into();
        let address = "--host 127.0.0.1 --port 8080";
        let chosen = format!("{} {address}", settings.server_options);
        assert!(line(&settings).ends_with(&chosen));
    }

    #[cfg(windows)]
    #[test]
    fn llama_server_tells_its_context_in_its_properties() {
        let (endpoint, server) = scripted(vec![
            (
                200,
                json!({"data":[{"id":"own", "meta":{"n_ctx_train":262_144}}]}),
            ),
            (200, json!({"default_generation_settings":{"n_ctx":40_000}})),
        ]);
        let port = endpoint.base.trim_end_matches("/v1").rsplit(':').next();
        let settings = ModelSettings {
            port: port.unwrap().parse().unwrap(),
            alias: "name".into(),
            ..Default::default()
        };
        let limits = fitted(&settings).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("get /props "));
        assert_eq!((limits.prompt_budget, limits.max_tokens), (29_744, 10_000));
    }

    #[test]
    fn the_model_is_the_chosen_one_or_what_the_server_offers() {
        let body = json!({"data":[{"id":"a", "meta":{"n_ctx_train":9000}}, {"id":"b"}]});
        let models = listed(&body).unwrap();
        assert_eq!(models[0].context, None);
        assert!(models[0].images);
        let mut settings = ModelSettings::default();
        assert_eq!(choose(models.clone(), &settings).unwrap().id, "a");
        settings.alias = "c".into();
        assert_eq!(choose(models.clone(), &settings).unwrap().id, "c");
        // An external server has its own choice, and its first model when that one is gone.
        settings.external = true;
        assert_eq!(choose(models.clone(), &settings).unwrap().id, "a");
        settings.set_model_name("b".into());
        assert_eq!(choose(models.clone(), &settings).unwrap().id, "b");
        settings.set_model_name("gone".into());
        assert_eq!(choose(models, &settings).unwrap().id, "a");
        assert!(choose(Vec::new(), &settings).is_err());
        assert_eq!(settings.alias, "c");
    }

    #[test]
    fn a_public_address_is_never_contacted() {
        // An address needs no lookup, so this fails before any connection is made.
        let error = client().get("http://8.8.8.8/v1/models").call().unwrap_err();
        assert!(error.to_string().contains("not on your own network"));
    }

    #[test]
    fn stopping_interrupts_a_silent_server_before_and_during_the_reply() {
        let event = json!({"choices":[{"delta":{"content":"Partial"}}]});
        let partial = format!(
            "HTTP/1.1 200 OK
Content-Type: text/event-stream

data: {event}

"
        );
        for reply in [String::new(), partial] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let settings = ModelSettings {
                port: listener.local_addr().unwrap().port(),
                ..Default::default()
            };
            let (done, wait) = mpsc::channel::<()>();
            let cancelled = std::sync::Arc::new(AtomicBool::new(false));
            let stop = std::sync::Arc::clone(&cancelled);
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                assert_ne!(socket.read(&mut [0; 4096]).unwrap(), 0);
                socket.write_all(reply.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Release);
                // The connection stays open and silent until the client has returned.
                wait.recv_timeout(Duration::from_secs(3)).is_ok()
            });
            let result = complete(
                "fixture",
                &[],
                &json!([]),
                &Run {
                    cancelled: &cancelled,
                    client: &client(),
                    images: &[],
                    settings: &settings,
                    starting: false,
                    steering: &Mutex::default(),
                    #[cfg(windows)]
                    processes: &Default::default(),
                    report: &|_| {},
                    terminals: None,
                    approval: &|_| Permission::Deny,
                },
            );
            assert!(result.is_err());
            let _ = done.send(());
            assert!(server.join().unwrap(), "the client waited for the server");
        }
    }
}
