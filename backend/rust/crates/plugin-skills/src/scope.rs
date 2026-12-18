//! Where an item applies. A scope has five specificity levels, from broadest to narrowest:
//! 0. `agent` (every channel)
//! 1. `plugin:<name>` (every channel registered by that plugin or matching `<name>-*`)
//! 2. `channel:<name>` (one channel, one account)
//! 3. `group_role:<role>` (one relationship role group such as `customer`, `partner`, `staff`)
//! 4. `peer:<id>` or `peer:<channel>/<id>` (one specific user or conversation)
//!
//! A turn gets the items whose scopes match it, broad ones first and narrow ones last:
//! the narrower scope is more specific and wins when two disagree.

use agent_proto::valid_channel_name;

/// The whole agent.
pub const AGENT: &str = "agent";
/// Every channel of one plugin.
pub const PLUGIN: &str = "plugin";
/// One channel.
pub const CHANNEL: &str = "channel";
/// One relationship role group.
pub const GROUP_ROLE: &str = "group_role";
/// One specific peer (user or conversation), optionally scoped to a channel.
pub const PEER: &str = "peer";

/// Well-known group role names supported by default.
pub const KNOWN_ROLES: &[&str] = &[
    "stranger",
    "customer",
    "partner",
    "staff",
    "friend",
    "family",
];

/// Whether `name` is a valid group role name (same rules as [`valid_channel_name`]).
pub fn valid_role_name(name: &str) -> bool {
    valid_channel_name(name)
}

/// Whether `key` is a valid peer key: 1..=160 bytes in `[a-zA-Z0-9._:@/-]`, not starting or ending
/// with `/`, containing at most one `/`, and if formatted as `<ch>/<pid>` then `<ch>` must satisfy
/// [`valid_channel_name`].
pub fn valid_peer_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 160 {
        return false;
    }
    if bytes[0] == b'/' || bytes[bytes.len() - 1] == b'/' {
        return false;
    }
    if !bytes.iter().all(|b| {
        b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b':' | b'@' | b'/' | b'-')
    }) {
        return false;
    }
    if let Some((ch, pid)) = key.split_once('/') {
        if pid.is_empty() || pid.contains('/') || !valid_channel_name(ch) {
            return false;
        }
    }
    true
}

/// How specific a scope kind is: 0 the whole agent, 1 a plugin, 2 a channel,
/// 3 a group role, 4 a specific peer.
pub fn rank(kind: &str) -> u8 {
    match kind {
        PLUGIN => 1,
        CHANNEL => 2,
        GROUP_ROLE => 3,
        PEER => 4,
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
            "scope {scope:?}: use agent, plugin:<name>, channel:<name>, group_role:<role> or peer:<id>"
        ));
    };
    let kind = match kind {
        PLUGIN => PLUGIN,
        CHANNEL => CHANNEL,
        GROUP_ROLE => GROUP_ROLE,
        PEER => PEER,
        _ => {
            return Err(format!(
                "scope {scope:?}: use agent, plugin:<name>, channel:<name>, group_role:<role> or peer:<id>"
            ))
        }
    };
    match kind {
        PLUGIN | CHANNEL => {
            if !valid_channel_name(key) {
                return Err(format!("scope {scope:?}: {key:?} is not a valid {kind} name"));
            }
        }
        GROUP_ROLE => {
            if !valid_role_name(key) {
                return Err(format!("scope {scope:?}: {key:?} is not a valid {kind} name"));
            }
        }
        PEER => {
            if !valid_peer_key(key) {
                return Err(format!("scope {scope:?}: {key:?} is not a valid {kind} key"));
            }
        }
        _ => unreachable!(),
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

/// Routing target of a turn used to evaluate multi-level scopes.
#[derive(Debug, Clone, Default)]
pub struct ScopeTarget<'a> {
    /// Channel name handling the turn.
    pub channel: Option<&'a str>,
    /// Relationship group role of the peer, if known.
    pub group_role: Option<&'a str>,
    /// User identifier of the peer on the channel.
    pub user_id: Option<&'a str>,
    /// Conversation or thread identifier on the channel.
    pub conversation_id: Option<&'a str>,
}

fn peer_matches(key: &str, target: &ScopeTarget<'_>) -> bool {
    let matches_id = |pid: &str| {
        target.user_id == Some(pid) || target.conversation_id == Some(pid)
    };
    match key.split_once('/') {
        Some((ch, pid)) => target.channel == Some(ch) && matches_id(pid),
        None => matches_id(key),
    }
}

/// How specifically the scopes match `target`: 0 the whole agent, 1 its plugin, 2 the channel,
/// 3 the group role, 4 the specific peer; `None` when none matches. No scopes means the whole
/// agent. `plugin_of` names the plugin a channel comes from.
pub fn reach_target(
    scopes: &[String],
    target: &ScopeTarget<'_>,
    plugin_of: &dyn Fn(&str) -> Option<String>,
) -> Option<u8> {
    if scopes.is_empty() {
        return Some(0);
    }
    let owner = target.channel.and_then(plugin_of);
    let mut best: Option<u8> = None;
    for scope in scopes {
        let Ok((kind, key)) = parse(scope) else {
            continue;
        };
        let matches = match kind {
            AGENT => true,
            PLUGIN => {
                owner.as_deref() == Some(key)
                    || (!key.is_empty()
                        && target.channel.is_some_and(|ch| {
                            ch.strip_prefix(key)
                                .is_some_and(|rest| rest.starts_with('-'))
                        }))
            }
            CHANNEL => target.channel == Some(key),
            GROUP_ROLE => target
                .group_role
                .is_some_and(|role| role.trim().eq_ignore_ascii_case(key)),
            PEER => peer_matches(key, target),
            _ => false,
        };
        if matches {
            let r = rank(kind);
            best = Some(best.map_or(r, |b| b.max(r)));
        }
    }
    best
}

/// How specifically the scopes match a turn on `channel`: 0 the whole agent, 1 its plugin,
/// 2 the channel itself; `None` when none does. No scopes means the whole agent. `plugin_of`
/// names the plugin a channel comes from.
pub fn reach(
    scopes: &[String],
    channel: Option<&str>,
    plugin_of: &dyn Fn(&str) -> Option<String>,
) -> Option<u8> {
    reach_target(
        scopes,
        &ScopeTarget {
            channel,
            ..ScopeTarget::default()
        },
        plugin_of,
    )
}
