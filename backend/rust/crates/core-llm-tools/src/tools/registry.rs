//! Registry of tools an agent may invoke, indexed by name.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use agent_proto::{ToolHandler, ToolSchema, ToolSpecMeta};
use regex::Regex;

fn tool_name_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("valid tool name regex"))
}

pub fn validate_tool_spec(spec: &ToolSpecMeta) -> anyhow::Result<()> {
    if !tool_name_re().is_match(&spec.name) {
        anyhow::bail!(
            "Invalid tool name {:?}: use 1-64 letters, digits, '_' or '-'",
            spec.name
        );
    }
    if !(spec.timeout_s > 0.0 && spec.timeout_s.is_finite()) {
        anyhow::bail!("Tool {}: timeout_s must be positive", spec.name);
    }
    if spec.max_result_chars == 0 {
        anyhow::bail!("Tool {}: max_result_chars must be positive", spec.name);
    }
    Ok(())
}

#[derive(Default, Clone)]
pub struct ToolRegistry {
    handlers: Vec<Arc<dyn ToolHandler>>,
    index: HashMap<String, usize>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_handlers(
        handlers: impl IntoIterator<Item = Arc<dyn ToolHandler>>,
    ) -> anyhow::Result<Self> {
        let mut reg = Self::new();
        for handler in handlers {
            reg.register(handler)?;
        }
        Ok(reg)
    }

    pub fn register(&mut self, handler: Arc<dyn ToolHandler>) -> anyhow::Result<()> {
        let spec = handler.spec();
        validate_tool_spec(spec)?;
        if self.index.contains_key(&spec.name) {
            anyhow::bail!("Tool already registered: {}", spec.name);
        }
        let pos = self.handlers.len();
        self.index.insert(spec.name.clone(), pos);
        self.handlers.push(handler);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn ToolHandler>> {
        self.index
            .get(name)
            .and_then(|&idx| self.handlers.get(idx))
            .cloned()
    }

    pub fn spec_meta(&self, name: &str) -> Option<ToolSpecMeta> {
        self.get(name).map(|h| h.spec().clone())
    }

    pub fn names(&self) -> Vec<String> {
        self.handlers
            .iter()
            .map(|h| h.spec().name.clone())
            .collect()
    }

    pub fn schemas(&self, allowed: Option<&[String]>) -> Vec<ToolSchema> {
        match allowed {
            None => self.handlers.iter().map(|h| h.spec().schema()).collect(),
            Some(list) => self
                .handlers
                .iter()
                .filter(|h| list.iter().any(|name| name == &h.spec().name))
                .map(|h| h.spec().schema())
                .collect(),
        }
    }

    pub fn subset(&self, names: &[String]) -> anyhow::Result<ToolRegistry> {
        let unknown: Vec<&str> = names
            .iter()
            .filter(|n| !self.index.contains_key(n.as_str()))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            anyhow::bail!("Unknown tool(s): {}", unknown.join(", "));
        }
        let mut sub = ToolRegistry::new();
        for name in names {
            if let Some(handler) = self.get(name) {
                sub.register(handler)?;
            }
        }
        Ok(sub)
    }
}
