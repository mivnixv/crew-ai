use crate::{
    Result, SCHEMA_VERSION,
    config::{Config, Role},
    provider::Catalog,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions, TryLockError},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Deserialize, Serialize)]
pub struct Agent {
    pub id: String,
    pub role: String,
    pub name: String,
    pub prompt: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Value>,
}

impl Agent {
    pub fn new(id: String, role: &Role, settings: &Config, catalog: &Catalog) -> Self {
        Self {
            id,
            role: role.id.clone(),
            name: role.name.clone(),
            prompt: role.prompt.clone(),
            provider: role.provider(settings, catalog).map(str::to_owned),
            model: role.model().map(str::to_owned),
            history: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct State {
    pub agents: Vec<Agent>,
    pub last_turn: u64,
    pub last_assignment: u64,
    pub active: bool,
    pub finished_requests: HashSet<String>,
    pub additions: HashMap<String, String>,
    pub claimed: Option<String>,
    pub handoff: Value,
    target: String,
    plan: Vec<Value>,
    outcomes: Vec<Value>,
    seq: u64,
    goal: Value,
    roles: Vec<Value>,
}

impl State {
    pub fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    pub fn next_agent_id(&self, offset: usize) -> String {
        let workers = self
            .agents
            .iter()
            .filter(|agent| agent.role != "orchestrator")
            .count();
        format!("agent-{}", workers + offset + 1)
    }

    pub fn controller(&self, role: &Role, settings: &Config, catalog: &Catalog) -> Agent {
        self.agent("orchestrator")
            .cloned()
            .unwrap_or_else(|| Agent::new("orchestrator".into(), role, settings, catalog))
    }

    pub fn read(directory: &Path) -> Result<Self> {
        Ok(snapshot(&directory.join("events.jsonl"))?.0)
    }

    pub fn unfinished(&self) -> Value {
        let completed: Vec<_> = self
            .outcomes
            .iter()
            .filter(|outcome| outcome.get("output").is_some())
            .collect();
        let remaining: Vec<_> = self
            .plan
            .iter()
            .filter(|task| {
                !completed
                    .iter()
                    .any(|outcome| outcome["assignment_id"] == task["assignment_id"])
            })
            .collect();
        json!({"turn_id": self.last_turn, "goal": self.goal, "target": self.target,
            "unfinished": remaining, "completed": completed})
    }

    fn apply(&mut self, event: Value) -> Result<()> {
        self.seq = event["seq"].as_u64().unwrap_or(self.seq + 1);
        let data = &event["data"];
        let request = event["request_id"].as_str();
        match event["event"].as_str() {
            Some("request_started") => self.claimed = request.map(str::to_owned),
            Some("request_requeued") => self.claimed = None,
            Some("started") => {
                self.last_turn = event["turn_id"].as_u64().unwrap_or(self.last_turn + 1);
                self.active = true;
                self.goal = data.clone();
                self.target = event["target"]
                    .as_str()
                    .unwrap_or("orchestrator")
                    .to_owned();
                self.plan.clear();
                self.outcomes.clear();
                if self.target == "orchestrator" {
                    self.handoff = Value::Null;
                }
            }
            Some("roles") => {
                self.roles = serde_json::from_value(data.clone())?;
            }
            Some("agent_added") => {
                let agent: Agent = serde_json::from_value(data.clone())?;
                if event["turn_id"].is_null()
                    && let Some(request) = request
                {
                    self.additions.insert(request.into(), agent.id.clone());
                }
                self.agents.push(agent);
            }
            Some("request_finished") => self.finish_request(request),
            Some("plan") => {
                if let Some(tasks) = data.as_array() {
                    self.plan.clone_from(tasks);
                    for task in tasks {
                        self.last_assignment = self
                            .last_assignment
                            .max(task["assignment_id"].as_u64().unwrap_or(0));
                    }
                }
            }
            Some("worker_started" | "worker") => {
                if event["event"] == "worker" {
                    self.outcomes.push(data.clone());
                }
                let role = data["assignment"]["role"].as_str().unwrap_or_default();
                let id = data["agent_id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        format!(
                            "legacy-{}",
                            data["assignment_id"].as_u64().unwrap_or_default()
                        )
                    });
                let status = if event["event"] == "worker_started" {
                    "running"
                } else if data["status"] == "interrupted" {
                    "interrupted"
                } else if data.get("error").is_some() {
                    "failed"
                } else {
                    "succeeded"
                };
                self.history(
                    &id,
                    role,
                    json!({
                        "turn_id": self.last_turn,
                        "assignment_id": data["assignment_id"],
                        "goal": self.goal,
                        "task": data["assignment"]["task"],
                        "status": status,
                        "output": data["output"],
                        "error": data["error"],
                    }),
                )?;
            }
            Some("completed" | "failed" | "interrupted") => {
                self.active = false;
                self.finish_request(request);
                if event["event"] == "interrupted" && self.target == "orchestrator" {
                    self.handoff = data.clone();
                }
                for agent in &mut self.agents {
                    if let Some(item) = agent.history.last_mut()
                        && item["turn_id"] == self.last_turn
                        && item["status"] == "running"
                    {
                        item["status"] = json!("interrupted");
                    }
                }
                let outcome = if event["event"] == "completed" {
                    "answer"
                } else {
                    "error"
                };
                if self.target == "orchestrator" {
                    self.history(
                        "orchestrator",
                        "orchestrator",
                        json!({
                            "turn_id": self.last_turn,
                            "goal": self.goal,
                            (outcome): if event["event"] == "interrupted" {
                                json!("interrupted by steer")
                            } else {
                                data.clone()
                            },
                        }),
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_request(&mut self, request: Option<&str>) {
        if let Some(request) = request {
            self.finished_requests.insert(request.to_owned());
            if self.claimed.as_deref() == Some(request) {
                self.claimed = None;
            }
        }
    }

    fn history(&mut self, id: &str, role: &str, entry: Value) -> Result<()> {
        if let Some(agent) = self.agents.iter_mut().find(|agent| agent.id == id) {
            if let Some(previous) = agent.history.last_mut()
                && !entry["assignment_id"].is_null()
                && previous["assignment_id"] == entry["assignment_id"]
            {
                *previous = entry;
            } else {
                agent.history.push(entry);
            }
        } else if let Some(preset) = self.roles.iter().find(|preset| preset["id"] == role) {
            // Transcripts written before persistent agents still retain role snapshots.
            self.agents.push(serde_json::from_value(json!({
                "id": id,
                "role": role,
                "name": preset["name"],
                "prompt": preset["prompt"],
                "provider": preset["provider"],
                "model": preset["model"],
                "history": [entry],
            }))?);
        }
        Ok(())
    }
}

pub struct Session {
    pub directory: PathBuf,
    pub state: State,
    pub request_id: Option<String>,
    pub target: Option<String>,
    seq: u64,
    events: File,
    _lock: File,
}

impl Session {
    pub fn create(root: &Path) -> Result<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let pending = tempfile::Builder::new()
            .prefix(&format!("{nanos:020}-"))
            .tempdir_in(root.join("sessions"))?;
        File::create_new(pending.path().join("events.jsonl"))?;
        let mut session =
            Self::try_open(pending.path().to_owned())?.ok_or("new session unexpectedly busy")?;
        session.directory = pending.keep();
        Ok(session)
    }

    pub fn try_open(directory: PathBuf) -> Result<Option<Self>> {
        let path = directory.join("events.jsonl");
        let mut events = OpenOptions::new().write(true).open(&path)?;
        let lock = match lock(&directory)? {
            Some(lock) => lock,
            None => return Ok(None),
        };
        let (state, complete_bytes) = snapshot(&path)?;
        if events.metadata()?.len() > complete_bytes {
            events.set_len(complete_bytes)?;
        }
        events.seek(SeekFrom::End(0))?;
        Ok(Some(Self {
            directory,
            seq: state.seq,
            request_id: state.claimed.clone(),
            target: None,
            state,
            events,
            _lock: lock,
        }))
    }

    pub fn recover_interrupted(&mut self, output: Option<&mut dyn Write>) -> Result<()> {
        if self.state.active {
            let message = json!("the previous request was interrupted");
            let turn = self.state.last_turn;
            self.record(Some(turn), "failed", message, output)?;
        } else if self.request_id.is_some() {
            // A claimed message can be retried if it had not started a turn.
            self.record(None, "request_requeued", Value::Null, output)?;
        }
        Ok(())
    }

    pub fn record(
        &mut self,
        turn: Option<u64>,
        event: &str,
        data: Value,
        mut output: Option<&mut dyn Write>,
    ) -> Result<()> {
        let value = json!({
            "schema_version": SCHEMA_VERSION,
            "session_id": self.directory.file_name().unwrap_or_default().to_string_lossy(),
            "process_id": std::process::id(),
            "seq": self.seq + 1,
            "request_id": self.request_id,
            "target": self.target,
            "turn_id": turn,
            "time_ms": SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
            "event": event,
            "data": data,
        });
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        self.events.write_all(&line)?;
        self.seq += 1;
        self.state.apply(value)?;
        if let Some(output) = output.as_mut() {
            output.write_all(&line)?;
            output.flush()?;
        }
        Ok(())
    }
}

pub fn inspect(directory: &Path) -> Result<Value> {
    let path = directory.join("events.jsonl");
    let (state, _) = snapshot(&path)?;
    let idle = lock(directory)?.is_some();
    let status = match (idle, state.active) {
        (true, true) => "interrupted",
        (true, false) => "waiting",
        (false, _) => "running",
    };
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "session_id": directory.file_name().unwrap_or_default().to_string_lossy(),
        "status": status,
        "turn_id": state.last_turn,
        "agents": state.agents,
    }))
}

fn lock(directory: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("crew.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn snapshot(path: &Path) -> Result<(State, u64)> {
    let mut input = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    let mut complete_bytes = 0;
    let mut state = State::default();
    loop {
        line.clear();
        let size = input.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            break;
        }
        state.apply(serde_json::from_slice(&line)?)?;
        complete_bytes += size as u64;
    }
    Ok((state, complete_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn interrupted_request_can_resume_after_a_partial_event() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("sessions"))?;
        let mut session = Session::create(root.path())?;
        let directory = session.directory.clone();
        session.record(Some(1), "started", json!("first request"), None)?;
        drop(session);
        let transcript = directory.join("events.jsonl");
        OpenOptions::new()
            .append(true)
            .open(&transcript)?
            .write_all(b"{\"seq\":2")?;
        assert_eq!(inspect(&directory)?["status"], "interrupted");

        let mut resumed = Session::try_open(directory.clone())?.unwrap();
        resumed.recover_interrupted(None)?;
        resumed.record(Some(2), "started", json!("second request"), None)?;
        resumed.record(Some(2), "completed", json!("done"), None)?;
        drop(resumed);

        let events: Vec<Value> = fs::read_to_string(transcript)?
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?;
        assert_eq!(events[1]["event"], "failed");
        assert_eq!(events[1]["turn_id"], 1);
        assert_eq!(events[3]["seq"], 4);
        assert_eq!(inspect(&directory)?["status"], "waiting");
        Ok(())
    }
}
