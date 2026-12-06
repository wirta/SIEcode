// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::model_settings::ModelSettings;
use crate::permissions::{Permission, Request};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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
    _job: Option<crate::agent_process::Job>,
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

#[cfg(windows)]
pub fn start_server(settings: &ModelSettings) -> Result<Server, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    settings.validate()?;
    let program = if settings.executable.as_os_str().is_empty() {
        crate::executable("llama-server", Some("SIECODE_LLAMA_SERVER"))?
    } else if settings.executable.is_absolute() && crate::is_executable(&settings.executable) {
        settings.executable.clone()
    } else {
        return Err("Choose an absolute path to the llama-server executable".into());
    };
    let mut command = Command::new(&program);
    command.args(["--host", "127.0.0.1", "--port", &settings.port.to_string()]);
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
    let turbo = supports_turbo(&program);
    command.args([
        "--parallel",
        "1",
        "--no-mmap",
        "--jinja",
        "--flash-attn",
        "on",
    ]);
    command.args(["--cache-type-k", "q8_0", "--cache-type-v"]);
    command.arg(if turbo { "turbo3" } else { "q8_0" });
    command.args(["--cache-ram", "2048", "--ctx-checkpoints", "4"]);
    command.args([
        "--batch-size",
        "1024",
        "--ubatch-size",
        "512",
        "--reasoning",
        "off",
    ]);
    command.args(["--top-p", "0.95", "--top-k", "20", "--min-p", "0.0"]);
    if settings.projector.as_os_str().is_empty() {
        command.arg("--no-mmproj");
    } else {
        if !settings.projector.is_absolute() || !settings.projector.is_file() {
            return Err("Choose the absolute path of a local multimodal projector".into());
        }
        command.arg("--mmproj").arg(&settings.projector);
    }
    let mut child = command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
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
    let job = crate::agent_process::Job::attach(&child).ok();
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
    if let Some(models) = available(settings.port) {
        return Err(format!(
            "A model server already answers on port {}: {}",
            settings.port,
            models.join(", ")
        ));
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
        if !ready && available(settings.port).is_some() {
            println!(
                "Model ready at http://127.0.0.1:{}/v1. Stop it with Ctrl+C.",
                settings.port
            );
            ready = true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Ask the executable itself; a file name does not prove TurboQuant support.
#[cfg(windows)]
fn supports_turbo(program: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(program)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .output()
        .is_ok_and(|help| {
            let text = [help.stdout, help.stderr].concat();
            String::from_utf8_lossy(&text)
                .to_lowercase()
                .contains("turbo3")
        })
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
    ureq::Agent::new_with_config(config)
}

fn endpoint(settings: &ModelSettings) -> String {
    format!("http://127.0.0.1:{}/v1", settings.port)
}

/// Model names of the server that answers now, whoever started it.
#[cfg(windows)]
pub fn available(port: u16) -> Option<Vec<String>> {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(2)))
        .build();
    let body = ureq::Agent::new_with_config(config)
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json::<Value>()
        .ok()?;
    Some(
        body["data"]
            .as_array()?
            .iter()
            .filter_map(|model| model["id"].as_str().map(str::to_owned))
            .collect(),
    )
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

/// Wait while a starting server loads its weights, then resolve the model name.
pub fn wait_for_model(run: &Run<'_>) -> Result<String, String> {
    let url = format!("{}/models", endpoint(run.settings));
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut announced = false;
    let models = loop {
        let request = run.client.get(&url);
        match interruptible(run, move || request.call())? {
            Ok(mut response) => {
                break response
                    .body_mut()
                    .with_config()
                    .limit(1024 * 1024)
                    .read_json::<Value>()
                    .map_err(http_error)?;
            }
            Err(error)
                if Instant::now() < deadline
                    && (run.starting || matches!(error, ureq::Error::StatusCode(503))) =>
            {
                if !announced {
                    (run.report)(Progress::Activity("Waiting for the model to load"));
                    announced = true;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(error) => {
                return Err(format!(
                    "No model server answered at {url}. Start the model and try again. ({error})"
                ));
            }
        }
    };
    let alias = run.settings.alias.trim();
    if !alias.is_empty() {
        return Ok(alias.into());
    }
    Ok(models
        .pointer("/data/0/id")
        .and_then(Value::as_str)
        .ok_or("llama-server did not report an available model")?
        .to_owned())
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
    if let Some(temperature) = settings.temperature {
        payload["temperature"] = json!(temperature);
    }
    // Qwen 3.6 otherwise rewrites earlier turns and invalidates the prompt cache.
    let family = format!(
        "{model} {} {}",
        settings.hf_model,
        settings.model_file.display()
    );
    if family.to_lowercase().contains("qwen3.6-") {
        payload["chat_template_kwargs"] = json!({"preserve_thinking":true});
    }
    let request = run
        .client
        .post(format!("{}/chat/completions", endpoint(settings)));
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
            return Err(format!("llama-server: {text}"));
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
                return Err("llama-server sent an unsupported tool call index".into());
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
                    "llama-server sent an incomplete tool call. Nothing was executed.".into(),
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
            Err("llama-server returned an incomplete or empty reply. Nothing was executed.".into())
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
        let line = line.map_err(|error| format!("llama-server stream: {error}"))?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let event: Value = serde_json::from_str(data)
            .map_err(|error| format!("Invalid llama-server stream event: {error}"))?;
        let before = stream.reply.text.len();
        stream.add(&event)?;
        if stream.reply.text.len() > before {
            (run.report)(Progress::Delta(&stream.reply.text[before..]));
        }
    }
    stream.finish()
}

fn http_error(error: ureq::Error) -> String {
    format!("llama-server: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    approval: &|_| Permission::Deny,
                },
            );
            assert!(result.is_err());
            let _ = done.send(());
            assert!(server.join().unwrap(), "the client waited for the server");
        }
    }
}
