//! Prompt sections, registry, and scope definitions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use agent_proto::{
    PromptEnv, SessionData, SessionSectionProvider, StepInfo, StepSectionProvider, TurnInfo,
    TurnSectionProvider,
};
use thiserror::Error;

use crate::graph_rules::is_valid_graph_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionScope {
    Session,
    Turn,
    Step,
}

#[derive(Debug, Clone, Error)]
pub enum PromptError {
    #[error("Invalid section name {0:?}: use lowercase letters, digits and '_'")]
    InvalidSectionName(String),
    #[error("Section already registered: {0}")]
    DuplicateRegistration(String),
    #[error("Unknown prompt section(s): {0}")]
    UnknownSections(String),
    #[error("Prompt section(s) listed twice: {0}")]
    DuplicateSelection(String),
}

#[derive(Clone)]
pub enum PromptSection {
    Session(Arc<dyn SessionSectionProvider>),
    Turn(Arc<dyn TurnSectionProvider>),
    Step(Arc<dyn StepSectionProvider>),
}

impl PromptSection {
    pub fn name(&self) -> &str {
        match self {
            Self::Session(p) => p.name(),
            Self::Turn(p) => p.name(),
            Self::Step(p) => p.name(),
        }
    }

    pub fn scope(&self) -> SectionScope {
        match self {
            Self::Session(_) => SectionScope::Session,
            Self::Turn(_) => SectionScope::Turn,
            Self::Step(_) => SectionScope::Step,
        }
    }
}

/// Function-backed session section provider.
pub struct FnSessionSection<F>
where
    F: Fn(&PromptEnv, &SessionData) -> Option<String> + Send + Sync,
{
    name: String,
    render_fn: F,
}

impl<F> FnSessionSection<F>
where
    F: Fn(&PromptEnv, &SessionData) -> Option<String> + Send + Sync,
{
    pub fn new(name: impl Into<String>, render_fn: F) -> Self {
        Self {
            name: name.into(),
            render_fn,
        }
    }
}

impl<F> SessionSectionProvider for FnSessionSection<F>
where
    F: Fn(&PromptEnv, &SessionData) -> Option<String> + Send + Sync,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, env: &PromptEnv, data: &SessionData) -> Option<String> {
        (self.render_fn)(env, data)
    }
}

/// Function-backed turn section provider.
pub struct FnTurnSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo) -> Option<String> + Send + Sync,
{
    name: String,
    render_fn: F,
}

impl<F> FnTurnSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo) -> Option<String> + Send + Sync,
{
    pub fn new(name: impl Into<String>, render_fn: F) -> Self {
        Self {
            name: name.into(),
            render_fn,
        }
    }
}

impl<F> TurnSectionProvider for FnTurnSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo) -> Option<String> + Send + Sync,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, env: &PromptEnv, turn: &TurnInfo) -> Option<String> {
        (self.render_fn)(env, turn)
    }
}

/// Function-backed step section provider.
pub struct FnStepSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo, &StepInfo) -> Option<String> + Send + Sync,
{
    name: String,
    render_fn: F,
}

impl<F> FnStepSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo, &StepInfo) -> Option<String> + Send + Sync,
{
    pub fn new(name: impl Into<String>, render_fn: F) -> Self {
        Self {
            name: name.into(),
            render_fn,
        }
    }
}

impl<F> StepSectionProvider for FnStepSection<F>
where
    F: Fn(&PromptEnv, &TurnInfo, &StepInfo) -> Option<String> + Send + Sync,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, env: &PromptEnv, turn: &TurnInfo, step: &StepInfo) -> Option<String> {
        (self.render_fn)(env, turn, step)
    }
}

#[derive(Clone, Default)]
pub struct SectionRegistry {
    order: Vec<String>,
    sections: HashMap<String, PromptSection>,
}

impl SectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, section: PromptSection) -> Result<(), PromptError> {
        let name = section.name().to_string();
        if !is_valid_graph_name(&name) {
            return Err(PromptError::InvalidSectionName(name));
        }
        if self.sections.contains_key(&name) {
            return Err(PromptError::DuplicateRegistration(name));
        }
        self.order.push(name.clone());
        self.sections.insert(name, section);
        Ok(())
    }

    pub fn register_session(
        &mut self,
        provider: Arc<dyn SessionSectionProvider>,
    ) -> Result<(), PromptError> {
        self.register(PromptSection::Session(provider))
    }

    pub fn register_turn(
        &mut self,
        provider: Arc<dyn TurnSectionProvider>,
    ) -> Result<(), PromptError> {
        self.register(PromptSection::Turn(provider))
    }

    pub fn register_step(
        &mut self,
        provider: Arc<dyn StepSectionProvider>,
    ) -> Result<(), PromptError> {
        self.register(PromptSection::Step(provider))
    }

    pub fn names(&self) -> Vec<String> {
        self.order.clone()
    }

    pub fn get(&self, name: &str) -> Option<&PromptSection> {
        self.sections.get(name)
    }

    pub fn select(&self, names: &[String]) -> Result<Vec<PromptSection>, PromptError> {
        let mut seen: HashSet<&str> = HashSet::with_capacity(names.len());
        let mut duplicates: Vec<&str> = Vec::new();
        let mut unknown: Vec<&str> = Vec::new();

        for name in names {
            if !seen.insert(name.as_str()) {
                duplicates.push(name.as_str());
            }
            if !self.sections.contains_key(name.as_str()) {
                unknown.push(name.as_str());
            }
        }

        if !duplicates.is_empty() {
            duplicates.sort_unstable();
            duplicates.dedup();
            return Err(PromptError::DuplicateSelection(duplicates.join(", ")));
        }
        if !unknown.is_empty() {
            return Err(PromptError::UnknownSections(unknown.join(", ")));
        }

        Ok(names
            .iter()
            .filter_map(|name| self.sections.get(name.as_str()).cloned())
            .collect())
    }
}
