use crate::{Result, session::Session};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Queue,
    Steer,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Work {
    Send { target: String, goal: String },
    Add { role: String },
}

#[derive(Deserialize, Serialize)]
pub struct Message {
    #[serde(default)]
    pub rank: i64,
    pub mode: Mode,
    pub work: Work,
}

#[derive(Serialize)]
pub struct Pending {
    pub id: String,
    pub message: Message,
}

pub struct Mailbox(PathBuf);

impl Mailbox {
    pub fn new(directory: &Path) -> Self {
        Self(directory.join("inbox"))
    }

    pub fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.0)?;
        let guard = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.join("queue.lock"))?;
        guard.lock()?;
        Ok(guard)
    }

    // Call modifications while holding the inbox lock.
    pub fn submit(&self, message: &Message) -> Result<String> {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let next = self
            .ids()?
            .iter()
            .filter_map(|id| id.split_once('-')?.0.parse::<u128>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mode = if message.mode == Mode::Steer {
            "steer"
        } else {
            "queue"
        };
        let mut file = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempfile_in(&self.0)?;
        let suffix = file
            .path()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let id = format!(
            "{:020}-{mode}-{}",
            timestamp.max(next),
            suffix.trim_start_matches(".incoming-")
        );
        serde_json::to_writer(&mut file, message)?;
        file.flush()?;
        file.persist_noclobber(self.0.join(format!("{id}.json")))?;
        Ok(id)
    }

    pub fn list(&self, session: &crate::session::State) -> Result<Vec<Pending>> {
        let mut pending = Vec::new();
        for id in self.ids()? {
            if session.finished_requests.contains(&id) || session.claimed.as_deref() == Some(&id) {
                continue;
            }
            let path = self.0.join(format!("{id}.json"));
            let message = serde_json::from_reader(File::open(path)?)?;
            pending.push(Pending { id, message });
        }
        pending.sort_unstable_by(|left, right| {
            let order = |item: &Pending| (item.message.mode != Mode::Steer, item.message.rank);
            (order(left), &left.id).cmp(&(order(right), &right.id))
        });
        Ok(pending)
    }

    pub fn next(&self, session: &Session) -> Result<Option<Pending>> {
        for id in self.ids()? {
            if session.state.finished_requests.contains(&id) {
                self.remove(&id)?;
            }
        }
        Ok(self.list(&session.state)?.into_iter().next())
    }

    pub fn reorder(&self, pending: Vec<Pending>, id: &str, front: bool) -> Result<()> {
        let mut pending = pending;
        let position = pending
            .iter()
            .position(|item| item.id == id)
            .ok_or("request is not pending")?;
        let mut item = pending.remove(position);
        let ranks = pending
            .iter()
            .filter(|other| other.message.mode == item.message.mode)
            .map(|other| other.message.rank);
        item.message.rank = if front {
            ranks.min().unwrap_or(0).saturating_sub(1)
        } else {
            ranks.max().unwrap_or(0).saturating_add(1)
        };
        let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
        serde_json::to_writer(&mut file, &item.message)?;
        file.persist(self.0.join(format!("{id}.json")))?;
        Ok(())
    }

    pub fn watermark(&self) -> Result<Option<String>> {
        Ok(self.ids()?.into_iter().max())
    }

    pub fn has_steer_after(&self, watermark: Option<&str>) -> Result<bool> {
        Ok(self
            .ids()?
            .iter()
            .any(|id| is_steer(id) && watermark.is_none_or(|last| id.as_str() > last)))
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        fs::remove_file(self.0.join(format!("{id}.json")))?;
        Ok(())
    }

    fn ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for item in fs::read_dir(&self.0)? {
            let item = item?;
            if let Some(name) = item.file_name().to_str()
                && let Some(id) = name.strip_suffix(".json")
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }
}

fn is_steer(id: &str) -> bool {
    id.split('-').nth(1) == Some("steer")
}
