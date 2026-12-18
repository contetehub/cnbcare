//! The `skills` plugin: skills, rules, multi-scope personas, role policies and reply drafts kept
//! in the database, written on the pages and bound to the whole agent, to a chat connector plugin (`plugin:<name>`),
//! to one account (a channel), to a relationship role (`group_role:<role>`) or to one contact/peer
//! (`peer:<id>`). Every change leaves a version to go back to. Each question carries the active
//! persona override, memory wall and autonomy policy, rules, persona and skills index of its turn
//! (turn section `skills_context`); the tools `skill_list`, `skill_view` and `skill_search` read
//! them, and a profile that sets `agent_writes` also gets `skill_write` and `skill_patch`. Its
//! tables (`agent_rt.sk_item`, `agent_rt.sk_item_version`, `agent_rt.sk_contact_persona`,
//! `agent_rt.sk_persona_sample`, `agent_rt.sk_role_policy`, `agent_rt.sk_persona_draft`) come
//! from the plugin migrations. A chat with the agent's model helps staff write items ([`studio`]).

pub mod check;
pub mod models;
pub mod persona_cloner;
pub mod persona_policy;
pub mod persona_store;
pub mod plugin;
pub mod routes;
pub mod scope;
pub mod store;
pub mod studio;
pub mod text;

pub use check::{check, Checked, ItemError};
pub use models::{new_id, Item, Version};
pub use persona_cloner::{AutoPersonaCloner, PersonaCloneJob, PersonaMessageObserver};
pub use persona_policy::{
    resolve_facet_from_maps, MemoryWallPostToolHook, MemoryWallPreToolHook, PersonaPolicyEngine,
    PolicySnapshotFn,
};
pub use persona_store::{
    builtin_role_policies, new_draft_id, ContactPersona, ContactPersonaPatch, PersonaDraft,
    PersonaSample, PostgresPersonaStore, RolePolicy,
};
pub use plugin::{render, SaveError, SkillsPlugin, SkillsRuntime, PLUGIN_NAME, SECTION};
pub use routes::skills_routes;
pub use scope::{reach, reach_target, ScopeTarget};
pub use store::{PostgresItemStore, StoreError};
pub use studio::{Known, Studio, StudioReply, Touched};
