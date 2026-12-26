//! Persistent cross-session notes (`agent` and `user`) separated by `\n§\n`, with character caps
//! and optimistic version locking.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use agent_proto::{MemoryBackend, MemoryKey, MemoryLimits, MemoryTarget, SessionData, StoredNotes};
use async_trait::async_trait;
use thiserror::Error;

pub const ENTRY_SEPARATOR: &str = "\n§\n";
pub const AGENT_NOTES_CHARS: usize = 2_200;
pub const USER_NOTES_CHARS: usize = 1_375;
pub const SAVE_ATTEMPTS: usize = 3;
pub const MATCHES_SHOWN: usize = 3;

#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct MemoryEditError(pub String);

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("{0}")]
    Edit(#[from] MemoryEditError),
    #[error(transparent)]
    Backend(#[from] anyhow::Error),
}

#[derive(Debug, Clone)]
pub struct MemoryChange {
    pub entries: Vec<String>,
    pub used: usize,
    pub limit: usize,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct MemorySnapshot {
    pub agent_notes: Vec<String>,
    pub user_notes: Vec<String>,
    pub limits: MemoryLimits,
    pub has_user: bool,
}

/// Thread-safe in-memory implementation of `agent_proto::MemoryBackend` with optimistic locking.
#[derive(Default)]
pub struct InMemoryMemoryBackend {
    notes: RwLock<HashMap<MemoryKey, StoredNotes>>,
}

impl InMemoryMemoryBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MemoryBackend for InMemoryMemoryBackend {
    async fn load(&self, key: &MemoryKey) -> anyhow::Result<StoredNotes> {
        let guard = self
            .notes
            .read()
            .map_err(|_| anyhow::anyhow!("memory backend lock poisoned"))?;
        Ok(guard.get(key).cloned().unwrap_or_default())
    }

    async fn save(
        &self,
        key: &MemoryKey,
        text: &str,
        expected_version: i32,
    ) -> anyhow::Result<bool> {
        let mut guard = self
            .notes
            .write()
            .map_err(|_| anyhow::anyhow!("memory backend lock poisoned"))?;
        let current_version = guard.get(key).map(|s| s.version).unwrap_or(0);
        if current_version != expected_version {
            return Ok(false);
        }
        guard.insert(
            key.clone(),
            StoredNotes {
                text: text.to_string(),
                version: expected_version + 1,
            },
        );
        Ok(true)
    }
}

/// Manages versioned agent and user memory notes over any `MemoryBackend`.
#[derive(Clone)]
pub struct MemoryService {
    backend: Arc<dyn MemoryBackend>,
    limits: MemoryLimits,
}

impl MemoryService {
    pub fn new(
        backend: Arc<dyn MemoryBackend>,
        limits: MemoryLimits,
    ) -> Result<Self, MemoryEditError> {
        if limits.agent_chars < 1 || limits.user_chars < 1 {
            return Err(MemoryEditError(
                "memory limits must be positive".to_string(),
            ));
        }
        Ok(Self { backend, limits })
    }

    pub fn with_default_limits(backend: Arc<dyn MemoryBackend>) -> Self {
        Self {
            backend,
            limits: MemoryLimits::default(),
        }
    }

    pub fn limits(&self) -> MemoryLimits {
        self.limits
    }

    pub fn limit_for(&self, target: &MemoryTarget) -> usize {
        match target {
            MemoryTarget::Agent => self.limits.agent_chars,
            MemoryTarget::User => self.limits.user_chars,
        }
    }

    pub async fn notes(&self, key: &MemoryKey) -> anyhow::Result<Vec<String>> {
        let stored = self.backend.load(key).await?;
        Ok(parse_entries(&stored.text))
    }

    pub async fn snapshot(
        &self,
        tenant_id: &str,
        agent: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<MemorySnapshot> {
        let agent_key = MemoryKey {
            tenant_id: tenant_id.to_string(),
            agent: agent.to_string(),
            target: MemoryTarget::Agent,
            user_id: String::new(),
        };
        let agent_notes = self.notes(&agent_key).await?;

        let (user_notes, has_user) = match user_id.filter(|u| !u.is_empty()) {
            Some(uid) => {
                let user_key = MemoryKey {
                    tenant_id: tenant_id.to_string(),
                    agent: agent.to_string(),
                    target: MemoryTarget::User,
                    user_id: uid.to_string(),
                };
                (self.notes(&user_key).await?, true)
            }
            None => (Vec::new(), false),
        };

        Ok(MemorySnapshot {
            agent_notes,
            user_notes,
            limits: self.limits,
            has_user,
        })
    }

    pub async fn session_data(
        &self,
        tenant_id: &str,
        agent: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<SessionData> {
        let snap = self.snapshot(tenant_id, agent, user_id).await?;
        Ok(SessionData {
            agent_notes: snap.agent_notes,
            user_notes: snap.user_notes,
            hide_agent_memory: false,
            hide_user_memory: false,
        })
    }

    pub async fn add(&self, key: &MemoryKey, content: &str) -> Result<MemoryChange, MemoryError> {
        let note = clean_note(content)?;
        self.edit(key, |entries| {
            if entries.iter().any(|e| e == &note) {
                Ok(None)
            } else {
                let mut next = entries.to_vec();
                next.push(note.clone());
                Ok(Some(next))
            }
        })
        .await
    }

    pub async fn replace(
        &self,
        key: &MemoryKey,
        old_text: &str,
        content: &str,
    ) -> Result<MemoryChange, MemoryError> {
        let note = clean_note(content)?;
        self.edit(key, |entries| {
            let idx = only_match(entries, old_text)?;
            let mut next = entries.to_vec();
            next[idx] = note.clone();
            Ok(Some(next))
        })
        .await
    }

    pub async fn remove(
        &self,
        key: &MemoryKey,
        old_text: &str,
    ) -> Result<MemoryChange, MemoryError> {
        self.edit(key, |entries| {
            let idx = only_match(entries, old_text)?;
            let mut next = entries.to_vec();
            next.remove(idx);
            Ok(Some(next))
        })
        .await
    }

    async fn edit<F>(&self, key: &MemoryKey, change: F) -> Result<MemoryChange, MemoryError>
    where
        F: Fn(&[String]) -> Result<Option<Vec<String>>, MemoryEditError>,
    {
        let limit = self.limit_for(&key.target);
        let target_name = match key.target {
            MemoryTarget::Agent => "agent",
            MemoryTarget::User => "user",
        };
        for _ in 0..SAVE_ATTEMPTS {
            let stored = self.backend.load(key).await?;
            let entries = parse_entries(&stored.text);
            let Some(updated) = change(&entries)? else {
                let used = entries_char_len(&entries);
                return Ok(MemoryChange {
                    entries,
                    used,
                    limit,
                    changed: false,
                });
            };
            let used = entries_char_len(&updated);
            if used > limit {
                return Err(MemoryEditError(format!(
                    "The {target_name} memory would use {used}/{limit} chars. Replace or remove older notes \
first, or save something shorter."
                ))
                .into());
            }
            let joined = updated.join(ENTRY_SEPARATOR);
            if self.backend.save(key, &joined, stored.version).await? {
                return Ok(MemoryChange {
                    entries: updated,
                    used,
                    limit,
                    changed: true,
                });
            }
        }
        Err(MemoryEditError(
            "The memory is being changed by another conversation right now; try again.".to_string(),
        )
        .into())
    }
}

/// Splits raw stored memory text on `\n§\n`, trimming whitespace and dropping empty entries.
pub fn parse_entries(text: &str) -> Vec<String> {
    text.split(ENTRY_SEPARATOR)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn entries_char_len(entries: &[String]) -> usize {
    if entries.is_empty() {
        return 0;
    }
    entries.join(ENTRY_SEPARATOR).chars().count()
}

fn clean_note(content: &str) -> Result<String, MemoryEditError> {
    let note = content.trim();
    if note.is_empty() {
        return Err(MemoryEditError("The note is empty.".to_string()));
    }
    if note.contains('§') {
        return Err(MemoryEditError(
            "A note may not contain the character '§'.".to_string(),
        ));
    }
    Ok(note.to_string())
}

fn only_match(entries: &[String], old_text: &str) -> Result<usize, MemoryEditError> {
    let needle = old_text.trim();
    if needle.is_empty() {
        return Err(MemoryEditError(
            "old_text is empty: give a part of the note to change.".to_string(),
        ));
    }
    let matches: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| entry.contains(needle).then_some(i))
        .collect();
    if matches.is_empty() {
        return Err(MemoryEditError(format!("No note contains {needle:?}.")));
    }
    if matches.len() > 1 {
        let shown = matches
            .iter()
            .take(MATCHES_SHOWN)
            .map(|&i| {
                let preview: String = entries[i].chars().take(60).collect();
                format!("{preview:?}")
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(MemoryEditError(format!(
            "{} notes contain {needle:?} ({shown}). Use a longer, unique part.",
            matches.len()
        )));
    }
    Ok(matches[0])
}
