use crate::{
    Result, SCHEMA_VERSION, config,
    mailbox::{Mailbox, Message, Mode, Pending, Work},
    provider::{self, Control},
    session::{Agent, Session, State},
    swarm,
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub fn start(root: &Path, goal: String, jsonl: bool) -> Result<()> {
    config::init(root)?;
    let crew = Session::create(root)?;
    drain(root, crew, None, Some(goal), jsonl)
}

pub fn resume(root: &Path, id: &str, jsonl: bool) -> Result<()> {
    let crew = Session::try_open(root.join("sessions").join(id))?
        .ok_or("this crew already has an active queue runner")?;
    drain(root, crew, None, None, jsonl)
}

pub fn submit(root: &Path, id: &str, message: Message, jsonl: bool) -> Result<()> {
    let directory = root.join("sessions").join(id);
    let inbox = Mailbox::new(&directory);
    let state = State::read(&directory)?;
    match &message.work {
        Work::Send { target, .. }
            if target != config::ORCHESTRATOR && state.agent(target).is_none() =>
        {
            return Err(format!("unknown agent {target:?}").into());
        }
        Work::Add { role }
            if role == config::ORCHESTRATOR
                || !config::load_roles(root)?
                    .iter()
                    .any(|preset| preset.id == *role) =>
        {
            return Err(format!("unknown worker role {role:?}").into());
        }
        _ => {}
    }
    let guard = inbox.lock()?;
    let request_id = inbox.submit(&message)?;
    let owner = Session::try_open(directory)?;
    drop(guard);
    if let Some(crew) = owner {
        drain(root, crew, Some(request_id), None, jsonl)
    } else {
        if jsonl {
            println!(
                "{}",
                json!({
                    "schema_version": SCHEMA_VERSION, "session_id": id,
                    "event":"request_queued", "request_id": request_id, "data": message,
                })
            );
        } else {
            println!("Queued {request_id}");
        }
        Ok(())
    }
}

fn drain(
    root: &Path,
    mut crew: Session,
    own: Option<String>,
    initial: Option<String>,
    jsonl: bool,
) -> Result<()> {
    let inbox = Mailbox::new(&crew.directory);
    eprintln!(
        "Session {}",
        crew.directory
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );
    let mut stdout = io::stdout().lock();
    crew.recover_interrupted(stream(&mut stdout, jsonl))?;
    let mut own_error = None;

    if let Some(goal) = initial {
        // Initialize the inbox so the first turn can receive steering.
        drop(inbox.lock()?);
        own_error = run_turn(
            root,
            &mut crew,
            &inbox,
            Turn {
                goal: &goal,
                target: config::ORCHESTRATOR,
                reassignment: &Value::Null,
                watermark: None,
            },
            &mut stdout,
            jsonl,
        )?
        .err();
    }

    loop {
        let guard = inbox.lock()?;
        let Some(pending) = inbox.next(&crew)? else {
            // Release ownership before allowing a new submitter to inspect it.
            drop(crew);
            drop(guard);
            break;
        };
        let watermark = inbox.watermark()?.unwrap_or_else(|| pending.id.clone());
        crew.request_id = Some(pending.id.clone());
        crew.target = None;
        crew.record(
            None,
            "request_started",
            json!(pending.message),
            stream(&mut stdout, jsonl),
        )?;
        drop(guard);

        let is_own = own.as_deref() == Some(&pending.id);
        let outcome = process(
            root,
            &mut crew,
            &inbox,
            &pending,
            &watermark,
            &mut stdout,
            jsonl,
        );
        if let Err(error) = outcome {
            if crew.state.active {
                crew.record(
                    Some(crew.state.last_turn),
                    "failed",
                    json!(error.to_string()),
                    stream(&mut stdout, jsonl),
                )?;
            } else if !crew.state.finished_requests.contains(&pending.id) {
                crew.record(
                    None,
                    "request_finished",
                    json!({"error":error.to_string()}),
                    stream(&mut stdout, jsonl),
                )?;
            }
            if is_own {
                own_error = Some(error);
            } else {
                eprintln!("crew-ai: request {}: {error}", pending.id);
            }
        }
        let guard = inbox.lock()?;
        inbox.remove(&pending.id)?;
        drop(guard);
    }
    own_error.map_or(Ok(()), Err)
}

fn process(
    root: &Path,
    crew: &mut Session,
    inbox: &Mailbox,
    pending: &Pending,
    watermark: &str,
    stdout: &mut dyn Write,
    jsonl: bool,
) -> Result<()> {
    let mut reassignment = if pending.message.mode == Mode::Steer {
        crew.state.handoff.clone()
    } else {
        Value::Null
    };
    let (goal, target) = match &pending.message.work {
        Work::Send { target, goal } => (goal.clone(), target.as_str()),
        Work::Add { role } => {
            let agent_id = if let Some(id) = crew.state.additions.get(&pending.id) {
                id.clone()
            } else {
                let settings = config::settings(root)?;
                let roles = config::load_roles(root)?;
                let catalog = provider::Catalog::discover(&settings.cli_providers)?;
                let preset = roles
                    .iter()
                    .find(|preset| preset.id == *role && preset.id != config::ORCHESTRATOR)
                    .ok_or_else(|| format!("unknown worker role {role:?}"))?;
                let agent = Agent::new(crew.state.next_agent_id(0), preset, &settings, &catalog);
                crew.record(None, "agent_added", json!(agent), stream(stdout, jsonl))?;
                agent.id
            };
            if let Some(goal) = reassignment["goal"]
                .as_str()
                .filter(|_| reassignment["target"] == config::ORCHESTRATOR)
            {
                let goal = goal.to_owned();
                reassignment["added_agent_id"] = json!(agent_id);
                (goal, config::ORCHESTRATOR)
            } else {
                crew.record(
                    None,
                    "request_finished",
                    json!({"agent_id": agent_id}),
                    stream(stdout, jsonl),
                )?;
                if !jsonl {
                    writeln!(stdout, "{agent_id}")?;
                }
                return Ok(());
            }
        }
    };
    run_turn(
        root,
        crew,
        inbox,
        Turn {
            goal: &goal,
            target,
            reassignment: &reassignment,
            watermark: Some(watermark),
        },
        stdout,
        jsonl,
    )?
}

struct Turn<'a> {
    goal: &'a str,
    target: &'a str,
    reassignment: &'a Value,
    watermark: Option<&'a str>,
}

fn run_turn(
    root: &Path,
    crew: &mut Session,
    inbox: &Mailbox,
    input: Turn<'_>,
    stdout: &mut dyn Write,
    jsonl: bool,
) -> Result<Result<()>> {
    let settings = config::settings(root)?;
    let roles = config::load_roles(root)?;
    let context = config::PromptContext::load(root)?;
    let catalog = provider::Catalog::discover(&settings.cli_providers)?;
    let role_snapshot: Vec<_> = roles
        .iter()
        .map(|role| role.describe(&settings, &catalog))
        .collect();
    let previous = crew.state.clone();
    let turn = previous.last_turn + 1;
    let scratch = crew.directory.clone();
    crew.target = Some(input.target.to_owned());
    let mut record = |event: &str, data: Value| -> Result<()> {
        crew.record(Some(turn), event, data, stream(stdout, jsonl))
    };
    record("started", json!(input.goal))?;
    record("roles", json!(role_snapshot))?;
    if !input.reassignment.is_null() && input.target == config::ORCHESTRATOR {
        record("reassigning", input.reassignment.clone())?;
    }

    let stop = AtomicBool::new(false);
    let control = Control {
        timeout: settings.timeout_seconds,
        stop: &stop,
    };
    let outcome = thread::scope(|scope| -> Result<Result<String>> {
        let (finished, done) = mpsc::channel();
        let stop_flag = &stop;
        let watermark = input.watermark;
        let watcher = scope.spawn(move || -> Result<()> {
            loop {
                match done.recv_timeout(Duration::from_millis(40)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        match inbox.has_steer_after(watermark) {
                            Ok(false) => {}
                            result => {
                                stop_flag.store(true, Ordering::Relaxed);
                                return result.map(|_| ());
                            }
                        }
                    }
                }
            }
        });
        let result = swarm::run(
            &settings,
            &roles,
            &context,
            &catalog,
            swarm::Request {
                scratch: &scratch,
                previous: &previous,
                goal: input.goal,
                target: input.target,
                reassignment: input.reassignment,
                control: &control,
            },
            &mut record,
        );
        let _ = finished.send(());
        watcher
            .join()
            .map_err(|_| "request monitor stopped unexpectedly")??;
        Ok(result)
    })?;

    match outcome {
        Ok(answer) => {
            record("completed", json!(answer))?;
            if !jsonl {
                writeln!(stdout, "{answer}")?;
            }
            Ok(Ok(()))
        }
        Err(_) if control.interrupted() => {
            let mut unfinished = crew.state.unfinished();
            // A second steer during planning still has the displaced work to hand over.
            if unfinished["unfinished"] == json!([])
                && unfinished["completed"] == json!([])
                && !input.reassignment.is_null()
                && input.target == config::ORCHESTRATOR
            {
                unfinished = input.reassignment.clone();
            }
            crew.record(Some(turn), "interrupted", unfinished, stream(stdout, jsonl))?;
            Ok(Ok(()))
        }
        Err(error) => {
            record("failed", json!(error.to_string()))?;
            Ok(Err(error))
        }
    }
}

fn stream(output: &mut dyn Write, jsonl: bool) -> Option<&mut dyn Write> {
    jsonl.then_some(output)
}
