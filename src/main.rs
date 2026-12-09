mod config;
mod mailbox;
mod provider;
mod runner;
mod session;
mod swarm;

use mailbox::{Mailbox, Message, Mode, Work};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SCHEMA_VERSION: u8 = 1;

const HELP: &str = "Usage: crew-ai <command>

  init                 Install default configuration and prompt files
  run [--jsonl] \"goal\"  Run the swarm; use --jsonl to stream session events
  run [--jsonl] -       Read the goal from stdin
  send <session-id> [--queue|--steer] [--to <agent-id>] [--jsonl] <goal|->
                        Send work to the Orchestrator or a specific agent
  continue <session-id> [--jsonl] <goal|->
                        Alias for send
  queue <session-id> [--json]
                        List pending requests
  queue run <session-id> [--jsonl]
                        Process saved requests when the crew is idle
  queue cancel <session-id> <request-id>
  queue move <session-id> <request-id> <front|back>
  agents <session-id> [--json]
                        List persistent agents; JSON includes their histories
  agent add <session-id> <role-id> [--queue|--steer]
                        Add an agent from a configured role preset
  providers [--json]   Discover and list provider CLIs
  providers use <id>   Select a provider CLI, or use auto to autodetect
  providers add <id> -- <command> [args...]
                       Register a provider CLI that reads stdin
  roles [--json]       List configured roles
  sessions [--json]    List saved session IDs, newest first
  show <session-id>    Print a session transcript as JSON Lines
  version              Print the binary version
  help                 Show this help";

fn main() {
    let result = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "arguments must be valid Unicode")
        })
        .collect::<std::result::Result<Vec<_>, _>>();
    if let Err(error) = result.map_err(Into::into).and_then(|args| cli(&args)) {
        eprintln!("crew-ai: {error}");
        std::process::exit(1);
    }
}

fn cli(args: &[String]) -> Result<()> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["help" | "-h" | "--help"] => println!("{HELP}"),
        ["version" | "--version" | "-V"] => println!("{}", env!("CARGO_PKG_VERSION")),
        ["init"] => {
            let root = data_root()?;
            config::init(&root)?;
            println!("{}", root.display());
        }
        ["roles"] | ["roles", "--json"] => {
            let root = data_root()?;
            config::init(&root)?;
            let roles = config::load_roles(&root)?;
            if args.len() == 2 {
                let settings = config::settings(&root)?;
                let catalog = provider::Catalog::discover(&settings.cli_providers)?;
                let roles: Vec<_> = roles
                    .iter()
                    .map(|role| role.describe(&settings, &catalog))
                    .collect();
                print_json(json!({"schema_version": SCHEMA_VERSION, "roles": roles}))?;
            } else {
                for role in roles {
                    println!("{}\t{}", role.id, role.name);
                }
            }
        }
        ["providers"] | ["providers", "--json" | "list"] | ["providers", "list", "--json"] => {
            let root = data_root()?;
            config::init(&root)?;
            let settings = config::settings(&root)?;
            let catalog = provider::Catalog::discover(&settings.cli_providers)?;
            let selected = catalog.selected(settings.default_provider.as_deref());
            let entries = catalog.list();
            if args.last() == Some(&"--json") {
                print_json(
                    json!({"schema_version": SCHEMA_VERSION, "selected": selected, "providers": entries}),
                )?;
            } else {
                for item in entries {
                    let id = item["id"].as_str().unwrap_or_default();
                    let state = if item["installed"] == true {
                        "installed"
                    } else {
                        "missing"
                    };
                    let marker = if selected == Some(id) { "*" } else { " " };
                    println!(
                        "{marker} {id}\t{state}\t{}",
                        item["command"].as_str().unwrap_or_default()
                    );
                }
            }
        }
        ["providers", "use", id] => {
            let root = data_root()?;
            config::init(&root)?;
            let mut settings = config::settings(&root)?;
            settings.default_provider = if *id == "auto" {
                None
            } else {
                let catalog = provider::Catalog::discover(&settings.cli_providers)?;
                catalog.require(id)?;
                catalog.selected(Some(id)).map(str::to_owned)
            };
            config::save(&root, &settings)?;
            println!("{id}");
        }
        ["providers", "add", id, "--", command, rest @ ..]
            if provider::valid_id(id)
                && !matches!(*id, "auto" | "openai" | "anthropic" | "claude-code") =>
        {
            let root = data_root()?;
            config::init(&root)?;
            let mut settings = config::settings(&root)?;
            settings
                .cli_providers
                .insert((*id).into(), provider::Adapter::custom(command, rest));
            provider::Catalog::discover(&settings.cli_providers)?.require(id)?;
            config::save(&root, &settings)?;
            println!("{id}");
        }
        ["run", rest @ ..] => {
            let (rest, jsonl) = match rest.strip_prefix(&["--jsonl"]) {
                Some(rest) => (rest, true),
                None => (rest, false),
            };
            runner::start(&data_root()?, read_goal(rest)?, jsonl)?;
        }
        ["send" | "continue", id, rest @ ..] if valid_session(id) => {
            let (message, jsonl) = read_message(rest)?;
            runner::submit(&data_root()?, id, message, jsonl)?;
        }
        ["queue", "run", id] | ["queue", "run", id, "--jsonl"] if valid_session(id) => {
            runner::resume(&data_root()?, id, args.last() == Some(&"--jsonl"))?;
        }
        ["queue", id] | ["queue", id, "--json"] if valid_session(id) => {
            let directory = data_root()?.join("sessions").join(id);
            session::State::read(&directory)?;
            let inbox = Mailbox::new(&directory);
            let _guard = inbox.lock()?;
            let state = session::State::read(&directory)?;
            let pending = inbox.list(&state)?;
            if args.len() == 3 {
                print_json(
                    json!({"schema_version": SCHEMA_VERSION, "session_id": id, "claimed": state.claimed, "requests": pending}),
                )?;
            } else {
                for item in pending {
                    let mode = if item.message.mode == Mode::Steer {
                        "steer"
                    } else {
                        "queue"
                    };
                    match item.message.work {
                        Work::Send { target, goal } => {
                            println!("{}\t{mode}\t{target}\t{goal}", item.id)
                        }
                        Work::Add { role } => println!("{}\t{mode}\tadd\t{role}", item.id),
                    }
                }
            }
        }
        ["queue", action @ "cancel", id, request]
        | ["queue", action @ "move", id, request, "front" | "back"]
            if valid_session(id) =>
        {
            let directory = data_root()?.join("sessions").join(id);
            session::State::read(&directory)?;
            let inbox = Mailbox::new(&directory);
            let _guard = inbox.lock()?;
            let pending = inbox.list(&session::State::read(&directory)?)?;
            if *action == "cancel" {
                if !pending.iter().any(|item| item.id == *request) {
                    return Err("request is not pending".into());
                }
                inbox.remove(request)?;
            } else {
                inbox.reorder(pending, request, args[4] == "front")?;
            }
        }
        ["agents", id] | ["agents", id, "--json"] if valid_session(id) => {
            let snapshot = session::inspect(&data_root()?.join("sessions").join(id))?;
            if args.len() == 3 {
                print_json(snapshot)?;
            } else {
                println!(
                    "Session {id} ({})",
                    snapshot["status"].as_str().unwrap_or_default()
                );
                if let Some(agents) = snapshot["agents"].as_array() {
                    for agent in agents {
                        println!(
                            "{}\t{}\t{}",
                            agent["id"].as_str().unwrap_or_default(),
                            agent["role"].as_str().unwrap_or_default(),
                            agent["name"].as_str().unwrap_or_default()
                        );
                    }
                }
            }
        }
        ["agent", "add", id, role] | ["agent", "add", id, role, "--queue" | "--steer"]
            if valid_session(id) =>
        {
            let mode = if args.last() == Some(&"--steer") {
                Mode::Steer
            } else {
                Mode::Queue
            };
            runner::submit(
                &data_root()?,
                id,
                Message {
                    mode,
                    rank: 0,
                    work: Work::Add {
                        role: (*role).into(),
                    },
                },
                false,
            )?;
        }
        ["sessions"] | ["sessions", "--json"] => {
            let path = data_root()?.join("sessions");
            let mut ids = Vec::new();
            if path.try_exists()? {
                for entry in fs::read_dir(path)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir()
                        && let Some(id) = entry
                            .file_name()
                            .into_string()
                            .ok()
                            .filter(|id| valid_session(id))
                    {
                        ids.push(id);
                    }
                }
            }
            ids.sort_unstable_by(|left, right| right.cmp(left));
            if args.len() == 2 {
                print_json(json!({"schema_version": SCHEMA_VERSION, "sessions": ids}))?;
            } else {
                for id in ids {
                    println!("{id}");
                }
            }
        }
        ["show", id] if valid_session(id) => {
            let mut file = File::open(data_root()?.join("sessions").join(id).join("events.jsonl"))?;
            io::copy(&mut file, &mut io::stdout().lock())?;
        }
        _ => return Err("invalid command or arguments. Run crew-ai help for usage".into()),
    }
    Ok(())
}

fn print_json(value: Value) -> Result<()> {
    writeln!(io::stdout().lock(), "{value}")?;
    Ok(())
}

fn data_root() -> Result<PathBuf> {
    let home = env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or("could not determine your home directory")?;
    Ok(home.join(".agents").join("crew-ai"))
}

fn valid_session(id: &str) -> bool {
    id.split_once('-').is_some_and(|(timestamp, suffix)| {
        timestamp.len() == 20
            && timestamp.bytes().all(|c| c.is_ascii_digit())
            && suffix.len() == 6
            && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}

fn read_message(mut args: &[&str]) -> Result<(Message, bool)> {
    let mut mode = None;
    let mut target = None;
    let mut jsonl = false;
    loop {
        args = match args {
            [flag @ ("--queue" | "--steer"), rest @ ..] if mode.is_none() => {
                mode = Some(if *flag == "--steer" {
                    Mode::Steer
                } else {
                    Mode::Queue
                });
                rest
            }
            ["--to", id, rest @ ..] if target.is_none() => {
                target = Some(*id);
                rest
            }
            ["--jsonl", rest @ ..] if !jsonl => {
                jsonl = true;
                rest
            }
            [flag, ..] if flag.starts_with("--") && *flag != "--" => {
                return Err(format!("unknown or duplicate option {flag:?}").into());
            }
            _ => break,
        };
    }
    Ok((
        Message {
            mode: mode.unwrap_or_default(),
            rank: 0,
            work: Work::Send {
                target: target.unwrap_or(config::ORCHESTRATOR).into(),
                goal: read_goal(args)?,
            },
        },
        jsonl,
    ))
}

fn read_goal(args: &[&str]) -> Result<String> {
    let goal = match args {
        ["-"] => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            input
        }
        ["--", text @ ..] => text.join(" "),
        text => text.join(" "),
    };
    if goal.trim().is_empty() {
        return Err("the goal cannot be empty".into());
    }
    Ok(goal)
}
