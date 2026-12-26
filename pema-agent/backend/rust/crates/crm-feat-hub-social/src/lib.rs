//! Native hub social channels & CRM bridge feature crate (`crm-feat-hub-social`).
//!
//! Replaces the legacy `pemahub-proxy.ts` with six staff-authenticated routes mounted by
//! `crm-server` under `/api/v1`:
//! - `GET  /hub/state`          — connector state merged with `clinic.hub_crm_link` count
//! - `POST /hub/rpc`            — RBAC-guarded RPC forwarder to `hub-connectors`
//! - `GET  /hub/photo`          — signed photo proxy (forwards exact `?query`)
//! - `GET  /hub/crm-link`       — read `hub_crm_link` / patient / appointments / `hub_photo_push`
//! - `POST /hub/crm-link`       — link or unlink conversation (`hub_crm_link` + `patient_channel`)
//! - `POST /hub/crm-book`       — find/create patient, book appointment, sync up to 3 chat photos,
//!                                link conversation, wake rules, send confirmation message
//! - `POST /hub/crm-push-photo` — push a clinical photo + caption via `hub-connectors` and log it
//!
//! Uses runtime `sqlx::query*` exclusively, keeps L1–L5 invariants intact, and never maps
//! connector/platform errors to HTTP 401.

#![forbid(unsafe_code)]

mod book;
mod connector;
mod error;
mod link;
mod push;
mod rbac;
mod router;

pub use router::router;
