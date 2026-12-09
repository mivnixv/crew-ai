use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Command, Stdio},
};

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crew-ai"));
    command.env("HOME", home).env("USERPROFILE", home);
    command
}

fn command(home: &Path, args: &[&str]) -> std::process::Output {
    cli(home).args(args).output().unwrap()
}

fn register(home: &Path, id: &str, mode: &str) {
    let python = if cfg!(windows) { "python" } else { "python3" };
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/provider_fixture.py");
    let output = command(
        home,
        &[
            "providers",
            "add",
            id,
            "--",
            python,
            fixture,
            mode,
            home.to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn failed_runs_stream_a_terminal_event_and_exit_nonzero() {
    let home = tempfile::tempdir().unwrap();
    register(home.path(), "bbdev", "fail");
    assert!(
        command(home.path(), &["providers", "use", "bbdev"])
            .status
            .success()
    );
    let output = cli(home.path())
        .args(["run", "--jsonl", "Review the evidence"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let events = String::from_utf8(output.stdout).unwrap();
    let terminal: Value = serde_json::from_str(events.lines().last().unwrap()).unwrap();
    assert_eq!(terminal["event"], "failed");
    assert!(terminal["data"].as_str().unwrap().contains("42"));
    assert_eq!(
        command(
            home.path(),
            &["show", terminal["session_id"].as_str().unwrap()]
        )
        .stdout,
        events.as_bytes()
    );
}

#[test]
fn installed_presets_drive_a_swarm_and_record_its_session() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".agents").join("crew-ai");
    assert!(command(home.path(), &["init"]).status.success());
    let agents = root.join("agents.md");
    let orchestrator = root.join("orchestrator.md");
    fs::remove_file(&orchestrator).unwrap();
    assert!(command(home.path(), &["init"]).status.success());
    assert!(
        fs::read_to_string(&orchestrator)
            .unwrap()
            .starts_with("# Orchestrator context")
    );
    let shared_context = "Use the field notes as evidence.";
    let orchestrator_context = "Summarize disagreements in a separate paragraph.";
    fs::write(&agents, shared_context).unwrap();
    fs::write(&orchestrator, orchestrator_context).unwrap();
    let presets = root.join("roles.json");
    let mut roles: Vec<Value> = serde_json::from_slice(&fs::read(&presets).unwrap()).unwrap();
    roles[1]["name"] = json!("Evidence Reader");
    roles[1]["provider"] = json!("worker");
    let edited_presets = serde_json::to_vec(&roles).unwrap();
    fs::write(&presets, &edited_presets).unwrap();
    assert!(command(home.path(), &["init"]).status.success());
    assert_eq!(fs::read(&presets).unwrap(), edited_presets);
    assert_eq!(fs::read_to_string(agents).unwrap(), shared_context);
    assert_eq!(
        fs::read_to_string(orchestrator).unwrap(),
        orchestrator_context
    );

    let settings = root.join("config.json");
    fs::write(&settings, br#"{"providers":{"openai":{"type":"openai"}},"default_provider":"openai","timeout_seconds":10}"#).unwrap();
    register(home.path(), "bbdev", "controller");
    register(home.path(), "worker", "worker");
    let selected = command(home.path(), &["providers", "use", "bbdev"]);
    assert!(
        selected.status.success(),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let listing = command(home.path(), &["providers", "--json"]);
    let listing: Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(listing["selected"], "bbdev");
    assert!(
        listing["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "bbdev" && entry["installed"] == true)
    );
    let config: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert!(config.get("providers").is_none());
    assert!(config.get("parallelism").is_none());
    assert!(config.get("max_tasks").is_none());
    assert_eq!(config["timeout_seconds"], 10);

    let role_output = command(home.path(), &["roles", "--json"]);
    assert!(role_output.status.success());
    let role_list: Value = serde_json::from_slice(&role_output.stdout).unwrap();
    assert_eq!(role_list["schema_version"], 1);
    assert_eq!(role_list["roles"][0]["kind"], "orchestrator");
    assert_eq!(role_list["roles"][0]["provider"], "bbdev");
    assert_eq!(role_list["roles"][1]["name"], "Evidence Reader");
    assert_eq!(role_list["roles"][1]["provider"], "worker");
    assert!(role_list["roles"][1]["model"].is_null());

    let mut child = cli(home.path())
        .args(["run", "--jsonl", "Review the evidence"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let process_id = child.id();
    let mut live = BufReader::new(child.stdout.take().unwrap());
    let mut streamed = String::new();
    for expected in ["started", "roles", "agent_added", "phase"] {
        let mut line = String::new();
        live.read_line(&mut line).unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["event"], expected);
        if expected == "roles" {
            assert_eq!(event["data"], role_list["roles"]);
        }
        streamed.push_str(&line);
    }
    fs::write(home.path().join("allow-plan"), "").unwrap();
    loop {
        let mut line = String::new();
        live.read_line(&mut line).unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        streamed.push_str(&line);
        if event["event"] == "worker" {
            assert_ne!(event["data"]["assignment_id"], 1);
            assert_eq!(event["data"]["output"], "worker finding");
            let id = event["session_id"].as_str().unwrap();
            let roster = command(home.path(), &["agents", id, "--json"]);
            assert!(roster.status.success());
            assert_eq!(
                serde_json::from_slice::<Value>(&roster.stdout).unwrap()["status"],
                "running"
            );
            let add = command(home.path(), &["agent", "add", id, "reviewer"]);
            assert!(add.status.success());
            let ack = String::from_utf8(add.stdout).unwrap();
            let request = ack.trim().strip_prefix("Queued ").unwrap();
            assert!(
                command(home.path(), &["queue", "cancel", id, request])
                    .status
                    .success()
            );
            fs::write(home.path().join("allow-first-worker"), "").unwrap();
            break;
        }
    }
    live.read_to_string(&mut streamed).unwrap();
    let run = child.wait_with_output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let list = command(home.path(), &["sessions"]);
    let ids = String::from_utf8(list.stdout).unwrap();
    assert_eq!(ids.lines().count(), 1);
    let id = ids.trim();
    let history = command(home.path(), &["sessions", "--json"]);
    assert!(history.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&history.stdout).unwrap(),
        json!({"schema_version": 1, "sessions": [id]})
    );
    let transcript = command(home.path(), &["show", ids.trim()]);
    assert!(transcript.status.success());
    let events = String::from_utf8(transcript.stdout).unwrap();
    assert_eq!(events, streamed);
    let events: Vec<Value> = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["schema_version"], 1);
        assert_eq!(event["session_id"], id);
        assert_eq!(event["seq"], index + 1);
        assert_eq!(event["process_id"], process_id);
    }
    for assignment_id in 1..=7 {
        let started = events
            .iter()
            .position(|event| {
                event["event"] == "worker_started"
                    && event["data"]["assignment_id"] == assignment_id
            })
            .unwrap();
        let done = events
            .iter()
            .position(|event| {
                event["event"] == "worker" && event["data"]["assignment_id"] == assignment_id
            })
            .unwrap();
        assert!(started < done);
    }
    assert_eq!(events[events.len() - 2]["data"]["phase"], "synthesizing");
    assert_eq!(events.last().unwrap()["event"], "completed");
    assert_eq!(events.last().unwrap()["data"], "combined answer");
    assert!(
        !command(home.path(), &["show", "../config.json"])
            .status
            .success()
    );
    fs::remove_dir_all(&root).unwrap();
    assert!(!root.exists());
    assert!(command(home.path(), &["sessions"]).stdout.is_empty());
}

#[test]
fn follow_up_reuses_agent_history_and_can_grow_the_crew() {
    let home = tempfile::tempdir().unwrap();
    register(home.path(), "bbdev", "crew");
    assert!(
        command(home.path(), &["providers", "use", "bbdev"])
            .status
            .success()
    );

    let first = command(home.path(), &["run", "--jsonl", "First request"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8(first.stdout).unwrap();
    let started: Value = serde_json::from_str(first_stdout.lines().next().unwrap()).unwrap();
    let id = started["session_id"].as_str().unwrap();
    let added = command(home.path(), &["agent", "add", id, "reviewer"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let added = String::from_utf8(added.stdout).unwrap();

    let second = command(home.path(), &["continue", id, "--jsonl", "Second request"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_stdout = String::from_utf8(second.stdout).unwrap();
    let started: Value = second_stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["event"] == "started")
        .unwrap();
    let last: Value = serde_json::from_str(second_stdout.lines().last().unwrap()).unwrap();
    assert_eq!(started["turn_id"], 2);
    assert_eq!(last["data"], "second answer");
    assert!(started["seq"].as_u64().unwrap() > first_stdout.lines().count() as u64);

    let roster = command(home.path(), &["agents", id, "--json"]);
    assert!(roster.status.success());
    let roster: Value = serde_json::from_slice(&roster.stdout).unwrap();
    assert_eq!(roster["status"], "waiting");
    assert_eq!(roster["turn_id"], 2);
    let agents = roster["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 4);
    assert_eq!(agents[0]["history"].as_array().unwrap().len(), 2);
    assert_eq!(agents[1]["history"][0]["output"], "first draft");
    assert_eq!(agents[1]["history"][1]["output"], "Extend draft done");
    assert_eq!(agents[2]["id"], added.trim());
    assert_eq!(agents[2]["history"][0]["output"], "Review draft done");
    assert_eq!(agents[3]["history"][0]["output"], "Find evidence done");

    let history = command(home.path(), &["sessions", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&history.stdout).unwrap()["sessions"],
        json!([id])
    );
    let transcript = command(home.path(), &["show", id]);
    let lines = String::from_utf8(transcript.stdout).unwrap();
    let ids: Vec<_> = lines
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event"] == "plan")
        .flat_map(|event| {
            event["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|assignment| assignment["assignment_id"].as_u64().unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(ids, vec![1, 2, 3, 4]);
}

#[test]
fn steering_reassigns_unfinished_work_and_preserves_managed_queue() {
    let home = tempfile::tempdir().unwrap();
    register(home.path(), "bbdev", "control");
    assert!(
        command(home.path(), &["providers", "use", "bbdev"])
            .status
            .success()
    );

    let mut run = cli(home.path())
        .args(["run", "--jsonl", "Start the crew"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut live = BufReader::new(run.stdout.take().unwrap());
    let mut line = String::new();
    let evidence = loop {
        line.clear();
        assert_ne!(live.read_line(&mut line).unwrap(), 0);
        let event: Value = serde_json::from_str(&line).unwrap();
        if event["event"] == "worker" && event["data"]["output"] == "Finished evidence done" {
            break event;
        }
    };
    let id = evidence["session_id"].as_str().unwrap();
    let researcher = evidence["data"]["agent_id"].as_str().unwrap();
    let send = |goal: &str| {
        let result = command(
            home.path(),
            &["send", id, "--to", researcher, "--jsonl", goal],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let ack: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(ack["event"], "request_queued");
        ack["request_id"].as_str().unwrap().to_owned()
    };
    let first = send("First queued command");
    let cancelled = send("Cancelled command");
    let moved = send("Moved command");
    assert!(
        command(home.path(), &["queue", "move", id, &moved, "front"])
            .status
            .success()
    );
    assert!(
        command(home.path(), &["queue", "cancel", id, &cancelled])
            .status
            .success()
    );
    let listing = command(home.path(), &["queue", id, "--json"]);
    let listing: Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(listing["requests"][0]["id"], moved);
    assert_eq!(listing["requests"][1]["id"], first);
    let add = command(home.path(), &["agent", "add", id, "reviewer", "--steer"]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    assert!(String::from_utf8_lossy(&add.stdout).starts_with("Queued "));

    let mut rest = String::new();
    live.read_to_string(&mut rest).unwrap();
    let result = run.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let transcript = command(home.path(), &["show", id]);
    let events: Vec<Value> = String::from_utf8(transcript.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let interrupted = events
        .iter()
        .find(|event| event["event"] == "interrupted")
        .unwrap();
    assert_eq!(
        interrupted["data"]["unfinished"][0]["task"],
        "Blocked draft"
    );
    assert!(
        events
            .iter()
            .any(|event| event["event"] == "worker" && event["data"]["status"] == "interrupted")
    );
    assert!(events.iter().any(|event| event["event"] == "worker"
        && event["data"]["output"] == "Reassigned draft done"
        && event["data"]["assignment"]["role"] == "reviewer"));
    let goals: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "started")
        .map(|event| event["data"].as_str().unwrap())
        .collect();
    assert_eq!(
        goals,
        [
            "Start the crew",
            "Start the crew",
            "Moved command",
            "First queued command"
        ]
    );
    let answers: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "completed")
        .map(|event| event["data"].as_str().unwrap())
        .collect();
    assert_eq!(
        answers,
        [
            "crew answer",
            "Moved command done",
            "First queued command done"
        ]
    );

    let mut direct = cli(home.path())
        .args(["send", id, "--to", researcher, "--jsonl", "Direct long"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut live = BufReader::new(direct.stdout.take().unwrap());
    loop {
        line.clear();
        assert_ne!(live.read_line(&mut line).unwrap(), 0);
        let event: Value = serde_json::from_str(&line).unwrap();
        if event["event"] == "worker_started" {
            break;
        }
    }
    let urgent = command(
        home.path(),
        &["send", id, "--steer", "--to", researcher, "Direct urgent"],
    );
    assert!(urgent.status.success());
    let mut rest = String::new();
    live.read_to_string(&mut rest).unwrap();
    assert!(direct.wait().unwrap().success());
    let events: Vec<Value> = rest
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        events
            .iter()
            .any(|event| event["event"] == "interrupted" && event["target"] == researcher)
    );
    let answer = events.last().unwrap();
    assert_eq!(answer["event"], "completed");
    assert_eq!(answer["target"], researcher);
    assert_eq!(answer["data"], "Direct urgent done");
}

#[cfg(unix)]
#[test]
fn discovers_an_installed_bbdev_without_registration() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let executable = home.path().join("bbdev");
    fs::write(&executable, "#!/bin/sh\nprintf 'provider found\\n'\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let output = cli(home.path())
        .env("PATH", home.path())
        .args(["providers", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let listing: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(listing["selected"], "bbdev");
}
