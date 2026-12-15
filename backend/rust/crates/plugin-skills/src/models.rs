//! What the skills plugin keeps: items (a skill, a set of rules or a persona text) with the scopes
//! they are bound to, and the versions each change leaves behind.

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

/// Item kinds.
pub const KINDS: [&str; 3] = ["skill", "rules", "persona"];
/// Item statuses.
pub const STATUSES: [&str; 3] = ["draft", "active", "archived"];
/// Who wrote an item.
pub const ORIGINS: [&str; 3] = ["admin", "plugin", "agent"];

/// A new item id, `itm-` and 12 hex digits.
pub fn new_id() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("itm-{}", &hex[..12])
}

/// A skill, a set of rules or a persona text.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// `itm-…`.
    pub id: String,
    /// `skill`, `rules` or `persona`.
    pub kind: String,
    /// Unique within its kind.
    pub name: String,
    /// One line: for a skill when to use it (it is in the index), for rules and persona what they are.
    pub description: String,
    /// The text.
    pub body: String,
    /// `draft`, `active` or `archived`.
    pub status: String,
    /// `admin`, `plugin` or `agent`.
    pub origin: String,
    /// `agent`, `plugin:<name>` or `channel:<name>`; none means the whole agent.
    pub scopes: Vec<String>,
    /// Free-form data of the page.
    pub meta: Map<String, Value>,
    /// Usage counters.
    pub usage: Map<String, Value>,
    /// Version number, from 1.
    pub version: i32,
    /// Who saved the version.
    pub updated_by: String,
    /// When the item was created.
    pub created_at: Option<DateTime<Utc>>,
    /// When the item last changed.
    pub updated_at: Option<DateTime<Utc>>,
}

impl Item {
    /// A new active admin item with no scopes (the whole agent).
    pub fn new(
        kind: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id(),
            kind: kind.into(),
            name: name.into(),
            description: description.into(),
            body: body.into(),
            status: "active".to_string(),
            origin: "admin".to_string(),
            scopes: Vec::new(),
            meta: Map::new(),
            usage: Map::new(),
            version: 1,
            updated_by: String::new(),
            created_at: None,
            updated_at: None,
        }
    }

    /// What a version keeps: everything a person can change.
    pub fn snapshot(&self) -> Value {
        json!({
            "kind": self.kind,
            "name": self.name,
            "description": self.description,
            "body": self.body,
            "status": self.status,
            "scopes": self.scopes,
            "meta": self.meta,
        })
    }

    /// The item as the admin page shows it.
    pub fn shown(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".to_string(), json!(self.id));
        if let Value::Object(snapshot) = self.snapshot() {
            out.extend(snapshot);
        }
        out.insert("origin".to_string(), json!(self.origin));
        out.insert("usage".to_string(), Value::Object(self.usage.clone()));
        out.insert("version".to_string(), json!(self.version));
        out.insert("updated_by".to_string(), json!(self.updated_by));
        out.insert("created_at".to_string(), iso(self.created_at));
        out.insert("updated_at".to_string(), iso(self.updated_at));
        Value::Object(out)
    }
}

/// One saved version of an item.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    /// The item.
    pub item_id: String,
    /// The version number.
    pub version: i32,
    /// [`Item::snapshot`] at that version.
    pub snapshot: Map<String, Value>,
    /// Who saved it.
    pub changed_by: String,
    /// Why.
    pub reason: String,
    /// When.
    pub created_at: DateTime<Utc>,
}

impl Version {
    /// The version as the admin page shows it.
    pub fn shown(&self) -> Value {
        json!({
            "version": self.version,
            "snapshot": self.snapshot,
            "changed_by": self.changed_by,
            "reason": self.reason,
            "created_at": self.created_at.to_rfc3339(),
        })
    }
}

fn iso(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |t| Value::String(t.to_rfc3339()))
}
