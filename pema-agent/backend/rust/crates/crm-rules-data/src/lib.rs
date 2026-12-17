//! CRM automation rules, staff guide search & seeding, demo/catalog seeding, and data retention.
//!
//! 1:1 Rust port of:
//! - [`crm_rules`]: `pema/clinic/crm_rules/{dates,records,protocols,profile,rules,engine,store,sql_store,runner,admin}.py`
//! - [`guide`]: `pema/clinic/actions/{guide_text,seed_guide,guide}.py`
//! - [`seed`]: `pema/clinic/actions/{catalog_seed,catalog,seed_demo}.py`
//! - [`retention`]: `pema/retention/{policy,rules,runner,schedule}.py`

pub mod audit;
pub mod crm_rules;
pub mod guide;
pub mod retention;
pub mod seed;
