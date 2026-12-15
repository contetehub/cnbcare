//! Where an item applies. A scope is `agent` (every channel), `plugin:<name>` (every channel that
//! plugin registered, `zalo` for each Zalo account) or `channel:<name>` (one channel, one account).
//! A channel gets the items whose scopes match it, the broad ones first and the narrow ones last:
//! the narrow one is the more specific and wins when two disagree.

use agent_proto::valid_channel_name;

/// The whole agent.
pub const AGENT: &str = "agent";
/// Every channel of one plugin.
pub const PLUGIN: &str = "plugin";
/// One channel.
pub const CHANNEL: &str = "channel";

/// How specific a scope kind is: 0 the whole agent, 1 a plugin, 2 a channel.
pub fn rank(kind: &str) -> u8 {
    match kind {
        PLUGIN => 1,
        CHANNEL => 2,
        _ => 0,
    }
}

/// `(kind, key)` of a scope; the error names what is wrong.
pub fn parse(scope: &str) -> Result<(&'static str, &str), String> {
    if scope == AGENT {
        return Ok((AGENT, ""));
    }
    let Some((kind, key)) = scope.split_once(':') else {
        return Err(format!(
            "scope {scope:?}: use agent, plugin:<name> or channel:<name>"
        ));
    };
    let kind = match kind {
        PLUGIN => PLUGIN,
        CHANNEL => CHANNEL,
        _ => {
            return Err(format!(
                "scope {scope:?}: use agent, plugin:<name> or channel:<name>"
            ))
        }
    };
    if !valid_channel_name(key) {
        return Err(format!("scope {scope:?}: {key:?} is not a valid {kind} name"));
    }
    Ok((kind, key))
}

/// The scopes checked and without repeats, in the order given; empty stays empty (the whole agent).
pub fn clean<'a>(scopes: impl IntoIterator<Item = &'a String>) -> Result<Vec<String>, String> {
    let mut found: Vec<String> = Vec::new();
    for scope in scopes {
        parse(scope)?;
        if !found.contains(scope) {
            found.push(scope.clone());
        }
    }
    Ok(found)
}

/// The scopes as one phrase for a person or a model; none means the whole agent.
pub fn scopes_text(scopes: &[String]) -> String {
    if scopes.is_empty() {
        "cả agent".to_string()
    } else {
        scopes.join(", ")
    }
}

/// How specifically the scopes match a turn on `channel`: 0 the whole agent, 1 its plugin,
/// 2 the channel itself; `None` when none does. No scopes means the whole agent. `plugin_of`
/// names the plugin a channel comes from.
pub fn reach(
    scopes: &[String],
    channel: Option<&str>,
    plugin_of: &dyn Fn(&str) -> Option<String>,
) -> Option<u8> {
    if scopes.is_empty() {
        return Some(0);
    }
    let owner = channel.and_then(plugin_of);
    let mut best: Option<u8> = None;
    for scope in scopes {
        let Ok((kind, key)) = parse(scope) else {
            continue;
        };
        let matches = kind == AGENT
            || (kind == CHANNEL && Some(key) == channel)
            || (kind == PLUGIN && owner.as_deref() == Some(key));
        if matches {
            let r = rank(kind);
            best = Some(best.map_or(r, |b| b.max(r)));
        }
    }
    best
}
