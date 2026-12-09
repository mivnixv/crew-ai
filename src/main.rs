mod config;
mod provider;
mod swarm;

use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SCHEMA_VERSION: u8 = 1;

const HELP: &str = "Usage: crew-ai <command>

  init                 Install default configuration and prompt files
  run [--jsonl] \"goal\"  Run the swarm; use --jsonl to stream session events
  run [--jsonl] -       Read the goal from stdin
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
            let jsonl = rest.first() == Some(&"--jsonl");
            let goal = if jsonl { &rest[1..] } else { rest };
            let goal = match goal {
                ["-"] => {
                    let mut input = String::new();
                    io::stdin().read_to_string(&mut input)?;
                    input
                }
                ["--", text @ ..] => text.join(" "),
                text => text.join(" "),
            };
            run(&data_root()?, &goal, jsonl)?;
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

fn run(root: &Path, goal: &str, jsonl: bool) -> Result<()> {
    if goal.trim().is_empty() {
        return Err("the goal cannot be empty".into());
    }
    config::init(root)?;
    let settings = config::settings(root)?;
    let roles = config::load_roles(root)?;
    let context = config::PromptContext::load(root)?;
    let catalog = provider::Catalog::discover(&settings.cli_providers)?;
    let role_snapshot: Vec<_> = roles
        .iter()
        .map(|role| role.describe(&settings, &catalog))
        .collect();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let pending = tempfile::Builder::new()
        .prefix(&format!("{nanos:020}-"))
        .tempdir_in(root.join("sessions"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(pending.path().join("events.jsonl"))?;
    let session = pending.keep();
    let id = session.file_name().unwrap_or_default().to_string_lossy();
    eprintln!("Session {id}");

    let mut seq = 0;
    let mut stdout = io::stdout().lock();
    let mut record = |event: &str, data: Value| -> Result<()> {
        seq += 1;
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let mut entry = serde_json::to_vec(&json!({
            "schema_version": SCHEMA_VERSION,
            "session_id": id,
            "process_id": std::process::id(),
            "seq": seq,
            "time_ms": timestamp,
            "event": event,
            "data": data,
        }))?;
        entry.push(b'\n');
        file.write_all(&entry)?;
        if jsonl {
            stdout.write_all(&entry)?;
            stdout.flush()?;
        }
        Ok(())
    };
    record("started", json!(goal))?;
    record("roles", json!(role_snapshot))?;
    match swarm::run(
        &settings,
        &roles,
        &context,
        &catalog,
        &session,
        goal,
        &mut record,
    ) {
        Ok(answer) => {
            record("completed", json!(answer))?;
            if !jsonl {
                writeln!(stdout, "{answer}")?;
            }
            Ok(())
        }
        Err(error) => {
            if let Err(log_error) = record("failed", json!(error.to_string())) {
                return Err(format!("{error}; could not record failure: {log_error}").into());
            }
            Err(error)
        }
    }
}
