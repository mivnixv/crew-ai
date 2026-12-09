use crate::{
    Result,
    provider::{Adapter, Catalog, valid_id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    num::{NonZeroU64, NonZeroUsize},
    path::Path,
};

pub const ORCHESTRATOR: &str = "orchestrator";
const AGENTS_CONTEXT: &str = "agents.md";
const ORCHESTRATOR_CONTEXT: &str = "orchestrator.md";

pub struct PromptContext {
    pub agents: String,
    pub orchestrator: String,
}

impl PromptContext {
    pub fn load(root: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = root.join(name);
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))
        };
        Ok(Self {
            agents: read(AGENTS_CONTEXT)?,
            orchestrator: read(ORCHESTRATOR_CONTEXT)?,
        })
    }
}

#[derive(Deserialize, Serialize)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cli_providers: BTreeMap<String, Adapter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallelism: Option<NonZeroUsize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tasks: Option<NonZeroUsize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<NonZeroU64>,
}

#[derive(Deserialize, Serialize)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub prompt: String,
    #[serde(skip_serializing)]
    provider: Option<String>,
    #[serde(skip_serializing)]
    model: Option<String>,
}

pub fn init(root: &Path) -> Result<()> {
    let mut directories = fs::DirBuilder::new();
    directories.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directories.mode(0o700);
    }
    directories.create(root.join("sessions"))?;
    for (name, data) in [
        (
            "config.json",
            include_bytes!("../presets/config.json").as_slice(),
        ),
        (
            "roles.json",
            include_bytes!("../presets/roles.json").as_slice(),
        ),
        (
            AGENTS_CONTEXT,
            include_bytes!("../presets/agents.md").as_slice(),
        ),
        (
            ORCHESTRATOR_CONTEXT,
            include_bytes!("../presets/orchestrator.md").as_slice(),
        ),
    ] {
        let path = root.join(name);
        if path.try_exists()? {
            continue;
        }
        let mut preset = tempfile::NamedTempFile::new_in(root)?;
        std::io::Write::write_all(&mut preset, data)?;
        if let Err(error) = preset.persist_noclobber(path)
            && error.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(error.error.into());
        }
    }
    Ok(())
}

pub fn settings(root: &Path) -> Result<Config> {
    let mut value: Value = read(root, "config.json")?;
    if let Some(object) = value.as_object_mut()
        && object.remove("providers").is_some()
    {
        // API-era selections refer to endpoints rather than installed executables.
        object.remove("default_provider");
    }
    Ok(serde_json::from_value(value).map_err(|error| format!("config.json: {error}"))?)
}

pub fn save(root: &Path, config: &Config) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer_pretty(&mut file, config)?;
    std::io::Write::write_all(&mut file, b"\n")?;
    file.persist(root.join("config.json"))?;
    Ok(())
}

pub fn load_roles(root: &Path) -> Result<Vec<Role>> {
    let roles: Vec<Role> = read(root, "roles.json")?;
    if roles.len() < 2 || !roles.iter().any(|role| role.id == ORCHESTRATOR) {
        return Err("roles.json requires the orchestrator and at least one subagent".into());
    }
    let mut ids = std::collections::HashSet::new();
    for role in &roles {
        if !valid_id(&role.id)
            || !ids.insert(&role.id)
            || role.name.trim().is_empty()
            || role.prompt.trim().is_empty()
        {
            return Err(format!("invalid or duplicate role {:?}. Each role requires a lowercase ID, name, and prompt", role.id).into());
        }
    }
    Ok(roles)
}

fn read<T: serde::de::DeserializeOwned>(root: &Path, name: &str) -> Result<T> {
    let path = root.join(name);
    let data = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(serde_json::from_slice(&data).map_err(|error| format!("{name}: {error}"))?)
}

impl Role {
    pub fn provider<'a>(&'a self, settings: &'a Config, catalog: &'a Catalog) -> Option<&'a str> {
        let preference = self
            .provider
            .as_deref()
            .or(settings.default_provider.as_deref());
        catalog.selected(preference).or(preference)
    }

    pub fn model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .filter(|model| !model.trim().is_empty())
    }

    pub fn describe(&self, settings: &Config, catalog: &Catalog) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "kind": if self.id == ORCHESTRATOR { "orchestrator" } else { "worker" },
            "prompt": self.prompt,
            "provider": self.provider(settings, catalog),
            "model": self.model(),
        })
    }
}
