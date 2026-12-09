use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Deserialize, Serialize)]
pub struct Adapter {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_flag: Option<String>,
    #[serde(default)]
    before_prompt: bool,
    #[serde(default)]
    input: Input,
    #[serde(default)]
    output: Output,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Input {
    #[default]
    Text,
    Antigravity,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Output {
    #[default]
    Text,
    Result,
    Response,
    Codex,
    Opencode,
    Antigravity,
    Grok,
}

impl Adapter {
    pub fn custom(command: &str, args: &[&str]) -> Self {
        Self {
            command: command.into(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            model_flag: None,
            before_prompt: false,
            input: Input::Text,
            output: Output::Text,
        }
    }
}

#[derive(Deserialize)]
struct Builtin {
    id: String,
    #[serde(flatten)]
    adapter: Adapter,
}

pub struct Catalog {
    entries: Vec<(String, Adapter, Option<PathBuf>)>,
}

impl Catalog {
    pub fn discover(custom: &BTreeMap<String, Adapter>) -> Result<Self> {
        let builtins: Vec<Builtin> =
            serde_json::from_str(include_str!("../presets/providers.json"))?;
        let mut entries = Vec::new();
        for Builtin { id, adapter } in builtins {
            let adapter = custom.get(&id).cloned().unwrap_or(adapter);
            let executable = executable(&adapter.command);
            entries.push((id, adapter, executable));
        }
        for (id, adapter) in custom {
            if !entries.iter().any(|(builtin, _, _)| id == builtin) {
                entries.push((id.clone(), adapter.clone(), executable(&adapter.command)));
            }
        }
        Ok(Self { entries })
    }

    pub fn selected<'a>(&'a self, preferred: Option<&str>) -> Option<&'a str> {
        match preferred {
            Some(id) => self.find(id).map(|(id, _, _)| id.as_str()),
            None => self
                .entries
                .iter()
                .find(|(_, _, path)| path.is_some())
                .map(|(id, _, _)| id.as_str()),
        }
    }

    pub fn list(&self) -> Vec<Value> {
        self.entries.iter().map(|(id, adapter, path)| {
            json!({"id": id, "command": adapter.command, "installed": path.is_some()})
        }).collect()
    }

    pub fn require(&self, id: &str) -> Result<(&Adapter, &Path)> {
        let (_, adapter, path) = self
            .find(id)
            .ok_or_else(|| format!("unknown provider {id:?}; run crew-ai providers"))?;
        let path = path.as_deref().ok_or_else(|| format!(
            "provider {id:?} requires {} on PATH; install and sign in with that CLI, then run crew-ai providers",
            adapter.command
        ))?;
        Ok((adapter, path))
    }

    fn find(&self, id: &str) -> Option<&(String, Adapter, Option<PathBuf>)> {
        let id = match id {
            "openai" => "codex",
            "anthropic" | "claude-code" => "claude",
            name => name,
        };
        self.entries.iter().find(|(name, _, _)| name == id)
    }
}

pub fn valid_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.len() <= 40
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn executable(command: &str) -> Option<PathBuf> {
    if command.is_empty() {
        return None;
    }
    let cwd = env::current_dir().ok()?;
    let command = Path::new(command);
    if command.is_absolute() || command.components().count() > 1 {
        return candidate(&cwd.join(command));
    }
    env::split_paths(&env::var_os("PATH")?).find_map(|dir| candidate(&cwd.join(dir).join(command)))
}

fn candidate(path: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let info = fs::metadata(path).ok()?;
        (info.is_file() && info.permissions().mode() & 0o111 != 0).then(|| path.to_owned())
    }
    #[cfg(windows)]
    {
        if path.is_file() {
            return Some(path.to_owned());
        }
        ["exe", "com", "cmd", "bat"]
            .into_iter()
            .map(|extension| path.with_extension(extension))
            .find(|candidate| candidate.is_file())
    }
}

#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("interrupted by a steer request")
    }
}

impl std::error::Error for Interrupted {}

pub struct Control<'a> {
    pub timeout: Option<NonZeroU64>,
    pub stop: &'a AtomicBool,
}

impl Control<'_> {
    pub fn interrupted(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.interrupted() {
            return Err(Interrupted.into());
        }
        Ok(())
    }
}

pub fn complete(
    catalog: &Catalog,
    id: &str,
    model: Option<&str>,
    scratch: &Path,
    control: &Control<'_>,
    system: &str,
    prompt: &str,
) -> Result<String> {
    control.check()?;
    let (adapter, executable) = catalog.require(id)?;
    let temp = tempfile::Builder::new()
        .prefix(".provider-")
        .tempdir_in(scratch)?;
    let prompt_file = temp.path().join("prompt.txt");
    let prompt = format!("{system}\n\n## Task input\n{prompt}");
    let input = match adapter.input {
        Input::Text => prompt.as_bytes().to_vec(),
        Input::Antigravity => {
            format!("{}\n", json!({"event":"user","message":{"content":prompt}})).into_bytes()
        }
    };
    fs::File::create(&prompt_file)?.write_all(&input)?;

    let mut command = Command::new(executable);
    let mut args: Vec<_> = adapter.args.iter().map(String::as_str).collect();
    if let Some(model) = model {
        let flag = adapter.model_flag.as_deref().ok_or_else(|| {
            format!("{id} has no model override configured; choose the model in the provider CLI")
        })?;
        let position = if adapter.before_prompt {
            args.len().saturating_sub(1)
        } else {
            args.iter()
                .position(|arg| matches!(*arg, "--" | "--prompt" | "{prompt}"))
                .unwrap_or(args.len())
        };
        args.splice(position..position, [flag, model]);
    }
    let prompt_on_stdin = !args
        .iter()
        .any(|arg| matches!(*arg, "{prompt}" | "{prompt_file}"));
    for arg in args {
        match arg {
            "{prompt}" => {
                if cfg!(windows)
                    && executable.extension().is_some_and(|extension| {
                        extension.eq_ignore_ascii_case("cmd")
                            || extension.eq_ignore_ascii_case("bat")
                    })
                {
                    return Err(format!("{id} needs its native executable on Windows for prompt arguments; use a stdin wrapper if only a batch shim is installed").into());
                }
                command.arg(&prompt);
            }
            "{prompt_file}" => {
                command.arg(&prompt_file);
            }
            _ => {
                command.arg(arg);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    control.check()?;
    let stdout = temp.path().join("stdout");
    let mut child = command
        .current_dir(temp.path())
        .env("NO_COLOR", "1")
        .env("TMPDIR", temp.path())
        .env("TEMP", temp.path())
        .env("TMP", temp.path())
        .stdin(if prompt_on_stdin {
            Stdio::from(fs::File::open(&prompt_file)?)
        } else {
            Stdio::null()
        })
        .stdout(fs::File::create(&stdout)?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not launch {id}: {error}"))?;

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if control.interrupted() {
            stop(&mut child)?;
            return Err(Interrupted.into());
        }
        if let Some(seconds) = control.timeout
            && started.elapsed() >= Duration::from_secs(seconds.get())
        {
            stop(&mut child)?;
            return Err(format!("{id} timed out after {seconds} seconds").into());
        }
        thread::sleep(Duration::from_millis(25));
    };

    if !status.success() {
        return Err(format!(
            "{id} exited with {status}; run its CLI directly to check sign-in and configuration"
        )
        .into());
    }
    adapter
        .output
        .answer(&fs::read_to_string(stdout)?)
        .map_err(|error| format!("{id}: {error}").into())
}

fn stop(child: &mut Child) -> Result<()> {
    #[cfg(unix)]
    {
        // The provider was spawned in its own process group.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    }
    #[cfg(windows)]
    if let Some(root) = env::var_os("SystemRoot") {
        let _ = Command::new(PathBuf::from(root).join("System32").join("taskkill.exe"))
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    child.wait()?;
    Ok(())
}

impl Output {
    fn answer(self, stdout: &str) -> Result<String> {
        let answer = match self {
            Self::Text => stdout.trim().to_owned(),
            Self::Result | Self::Response | Self::Grok => {
                let parsed: Value = serde_json::from_str(stdout)?;
                let value = if let Some(events) = parsed.as_array() {
                    events
                        .iter()
                        .rev()
                        .find(|event| event["type"] == "result")
                        .ok_or("no result event in provider output")?
                } else {
                    &parsed
                };
                if value["is_error"] == true
                    || value["error"].is_object()
                    || value["error"].is_string()
                {
                    return Err("the provider reported an error; check its CLI directly".into());
                }
                let field = match self {
                    Self::Response => "response",
                    Self::Grok => "text",
                    _ => "result",
                };
                value[field].as_str().unwrap_or_default().to_owned()
            }
            Self::Codex | Self::Opencode | Self::Antigravity => {
                let mut text = Vec::new();
                for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
                    let value: Value = serde_json::from_str(line)?;
                    match self {
                        Self::Codex
                            if value["type"] == "item.completed"
                                && value["item"]["type"] == "agent_message" =>
                        {
                            text.clear();
                            text.extend(value["item"]["text"].as_str().map(str::to_owned));
                        }
                        Self::Opencode if value["type"] == "text" => {
                            text.extend(value["part"]["text"].as_str().map(str::to_owned))
                        }
                        Self::Antigravity if value["event"] == "result" => {
                            text.extend(value["result"]["response"].as_str().map(str::to_owned))
                        }
                        _ => {}
                    }
                }
                text.join("\n")
            }
        };
        if answer.trim().is_empty() {
            return Err("provider returned no final text; check its CLI directly".into());
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::Output;

    #[test]
    fn extracts_final_provider_answers() {
        let codex = r#"{"type":"item.completed","item":{"type":"agent_message","text":"working"}}
{"type":"item.completed","item":{"type":"agent_message","text":"answer"}}
{"type":"turn.completed"}"#;
        let qwen = r#"[{"type":"assistant"},{"type":"result","result":"answer","is_error":false}]"#;
        let agy = r#"{"event":"result","result":{"response":"answer"}}"#;
        let opencode = r#"{"type":"text","part":{"text":"answer"}}"#;

        for (adapter, payload) in [
            (Output::Codex, codex),
            (Output::Result, qwen),
            (Output::Antigravity, agy),
            (Output::Opencode, opencode),
        ] {
            assert_eq!(adapter.answer(payload).unwrap(), "answer");
        }
        assert!(
            Output::Result
                .answer(r#"{"is_error":true,"result":"failed"}"#)
                .is_err()
        );
    }
}
