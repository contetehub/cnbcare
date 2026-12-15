//! The `skills` plugin: skills, rules and persona kept in the database, written on the pages and
//! bound to the whole agent, to a chat plugin (`zalo`) or to one account (a channel). Every change
//! leaves a version to go back to. Each question carries the rules, persona and skills index of its
//! channel (turn section `skills_context`); the tools `skill_list`, `skill_view` and `skill_search`
//! read them, and a profile that sets `agent_writes` also gets `skill_write` and `skill_patch`. Its
//! tables (`agent_rt.sk_item`, `agent_rt.sk_item_version`) come from the plugin migrations. A chat
//! with the agent's model helps staff write items ([`studio`]).

pub mod check;
pub mod models;
pub mod plugin;
pub mod routes;
pub mod scope;
pub mod store;
pub mod studio;
pub mod text;

pub use check::{check, Checked, ItemError};
pub use models::{new_id, Item, Version};
pub use plugin::{render, SaveError, SkillsPlugin, SkillsRuntime, PLUGIN_NAME, SECTION};
pub use routes::skills_routes;
pub use store::{PostgresItemStore, StoreError};
pub use studio::{Known, Studio, StudioReply, Touched};
