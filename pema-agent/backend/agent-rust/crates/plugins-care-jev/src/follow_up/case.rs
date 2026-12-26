//! Following up as a case on the agent's case engine:
//!
//! * trigger: the agent's answer to a customer in a followed one-to-one chat opens the case (or wakes
//!   the one that is there); the clock does the rest;
//! * goal: a customer who went quiet hears from the business once, at the right time, if they still
//!   care, and is left alone otherwise;
//! * verify: `check` reads the state again right before each send, also before a send tried again
//!   after an error (the error edge leads back to it);
//! * stop: the judgement, the words that mean "stop" (`stop_if`), two messages in a row without an
//!   answer (the counter `unanswered`), the hours, the gap, the day's cap.
//!
//! `quiet` waits for the silence, `judge` asks Jev (when it is on and sure) or the chat model what
//! state the customer is in, `check` waits for the time a message may go, `write` is the model's
//! one turn. A customer who writes again sends the case back to `quiet`.

use std::collections::BTreeMap;
use std::sync::Arc;

use agent_proto::{
    in_group, session_id_for, Budget, CaseCodeNodeRunner, CaseDecision, CaseNode, CaseServicePort, CaseSpec,
    ChatHistoryReader, Edge, EdgeOn, LlmRequest, Message, MessageObserver, ModelRouter,
    ObservedMessage, Origin, ReasoningEffort, ServiceHub, StopRules, TokenBudgetSpentError, Trigger,
    TriggerKind, WaitFor, PROACTIVE,
};
use anyhow::Context;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::rules::{
    asks_to_stop, decide, instruction_for, jev_question, judged_text, last_words, next_day,
    parse_verdict, read_jev, render_transcript, send_at, truncate_chars, FollowUpPolicy, State,
    Verdict, MAX_REASON_CHARS, SYSTEM_PROMPT,
};
use super::PLUGIN_NAME;

/// The case kind.
pub const KIND: &str = "follow_up";
/// The event that wakes a case when the agent answered the customer.
pub const EVENT: &str = "replied";
/// Messages read for a judgement (tool traffic included); the transcript keeps the newest.
pub const HISTORY: usize = 60;
/// Why a case stops when the customer used a word that means "stop".
pub const STOP_WORDS: &str = "Khách nhắn đừng liên hệ nữa (từ khóa).";
/// Why a case ends when following up is switched off for its channel.
pub const CHANNEL_OFF: &str = "Chăm sóc đã tắt cho kênh này.";
/// Minutes before asking again whether the channel is followed up, when that is not known yet.
const POLICY_RETRY_MIN: i64 = 10;

/// The plugin's settings, read from its profile config.
#[derive(Debug, Clone)]
pub struct FollowUpSettings {
    /// The old setting "channels": only seeds the per-channel switches, never decides a message.
    pub channels: Vec<String>,
    pub policy: FollowUpPolicy,
    pub judge_with_jev: bool,
    pub jev_min_confidence: f64,
    pub jev_timeout_s: f64,
}

impl Default for FollowUpSettings {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            policy: FollowUpPolicy::default(),
            judge_with_jev: true,
            jev_min_confidence: 0.6,
            jev_timeout_s: 4.0,
        }
    }
}

/// Reads `name` as whole minutes within `low..=high`, or the default when it is absent.
fn minutes(
    config: &Map<String, Value>,
    name: &str,
    default: Duration,
    low: i64,
    high: i64,
) -> anyhow::Result<Duration> {
    let Some(value) = config.get(name).filter(|v| !v.is_null()) else {
        return Ok(default);
    };
    let number = match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
    .with_context(|| format!("{name} must be a whole number of minutes"))?;
    if !(low..=high).contains(&number) {
        anyhow::bail!("{name} must be between {low} and {high}");
    }
    Ok(Duration::minutes(number))
}

/// Truthiness of a JSON config value (non-zero number, non-empty string/array/object, or `true`).
fn truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

impl FollowUpSettings {
    /// Reads the settings; errors name the setting that is out of range.
    pub fn of(config: &Map<String, Value>) -> anyhow::Result<Self> {
        let defaults = FollowUpPolicy::default();
        let mut channels: Vec<String> = Vec::new();
        for channel in config
            .get("channels")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            if !channels.iter().any(|c| c == channel) {
                channels.push(channel.to_string());
            }
        }
        let confidence = match config.get("jev_min_confidence") {
            None | Some(Value::Null) => 0.6,
            Some(value) => value
                .as_f64()
                .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
                .context("jev_min_confidence must be a number")?,
        };
        if !(0.0..=1.0).contains(&confidence) {
            anyhow::bail!("jev_min_confidence must be between 0 and 1");
        }
        let quiet = minutes(config, "quiet_after_min", defaults.quiet_after, 1, 1_440)?;
        let least = minutes(config, "min_after_min", defaults.min_after, 1, 1_440)?;
        let most = minutes(config, "max_after_min", defaults.max_after, 1, 20_160)?;
        if least > most {
            anyhow::bail!("min_after_min must not be over max_after_min");
        }
        let zone_name = config
            .get("timezone")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Asia/Ho_Chi_Minh");
        let timezone = core_context::parse_timezone(zone_name)
            .map_err(|_| anyhow::anyhow!("timezone {zone_name:?} is not a known time zone"))?;
        Ok(Self {
            channels,
            policy: FollowUpPolicy {
                timezone,
                quiet_after: quiet,
                min_after: least,
                max_after: most,
                ..defaults
            },
            judge_with_jev: truthy(config.get("judge_with_jev"), true),
            jev_min_confidence: confidence,
            jev_timeout_s: 4.0,
        })
    }
}

/// The state of a follow-up: the chat, the last answer of the agent, the judgement and its
/// appointment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowUpCase {
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    /// When the agent last answered the customer (the customer had just written).
    pub replied_at: DateTime<Utc>,
    #[serde(default)]
    pub judged_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub next_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub paused_until: Option<DateTime<Utc>>,
    /// When `check` let the last message go; `quiet` makes it `last_sent_at` once the turn is over.
    #[serde(default)]
    pub sending_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_sent_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub unanswered: i64,
    #[serde(default)]
    pub looks: i64,
    #[serde(default)]
    pub retries: i64,
}

/// Every field of [`FollowUpCase`], as the case engine checks counters against them.
pub const STATE_FIELDS: &[&str] = &[
    "channel",
    "conversation_id",
    "user_id",
    "replied_at",
    "judged_at",
    "state",
    "reason",
    "next_at",
    "paused_until",
    "sending_at",
    "last_sent_at",
    "unanswered",
    "looks",
    "retries",
];

impl FollowUpCase {
    /// Reads the case state the engine hands to a node.
    pub fn from_state(state: &Value) -> anyhow::Result<Self> {
        serde_json::from_value(state.clone()).context("the follow-up case state is unreadable")
    }
}

/// The key of a chat's case.
pub fn case_key(channel: &str, conversation_id: &str) -> String {
    format!("{channel}:{conversation_id}")
}

fn patch_of(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn at_value(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |at| json!(at))
}

/// The case's code nodes (`quiet`, `judge`, `check`) and what opens and wakes it (`heard`).
pub struct FollowUps {
    cases: Option<Arc<dyn CaseServicePort>>,
    history: Option<Arc<dyn ChatHistoryReader>>,
    models: Arc<dyn ModelRouter>,
    services: Arc<ServiceHub>,
    pub settings: FollowUpSettings,
}

impl FollowUps {
    /// Wires the node logic to the host's ports; the judge is looked up on every judgement so a
    /// `jev` plugin registered later is still used.
    pub fn new(
        cases: Option<Arc<dyn CaseServicePort>>,
        history: Option<Arc<dyn ChatHistoryReader>>,
        models: Arc<dyn ModelRouter>,
        services: Arc<ServiceHub>,
        settings: FollowUpSettings,
    ) -> Self {
        Self {
            cases,
            history,
            models,
            services,
            settings,
        }
    }

    fn cases(&self) -> anyhow::Result<&Arc<dyn CaseServicePort>> {
        self.cases
            .as_ref()
            .context("the case engine is not running (outside agent serve)")
    }

    /// Whether the channel is followed up; `None` while unknown. Looked up on every call: the plugin
    /// that provides the policy is registered after this one.
    fn proactive_on(&self, channel: &str) -> Option<bool> {
        self.services.channel_policy()?.proactive_on(channel)
    }

    /// What `node` decides when its channel is not known to be followed up; `None`: carry on.
    fn channel_gate(&self, case: &FollowUpCase, node: &str, now: DateTime<Utc>) -> Option<CaseDecision> {
        match self.proactive_on(&case.channel) {
            Some(true) => None,
            Some(false) => Some(CaseDecision {
                done: Some(CHANNEL_OFF.to_string()),
                ..CaseDecision::default()
            }),
            None => Some(CaseDecision {
                next: Some(node.to_string()),
                wait_for: Some(WaitFor::Clock),
                wake_at: Some(now + Duration::minutes(POLICY_RETRY_MIN)),
                note: "channel policy not known yet".to_string(),
                ..CaseDecision::default()
            }),
        }
    }

    /// The agent's answer to a customer opens the case of the chat, or wakes the one there with the
    /// customer's silence starting again. A message of the agent's own (this case's turn, a
    /// reminder) is not an answer.
    pub async fn heard(&self, message: &ObservedMessage) {
        if message.origin != Origin::Agent
            || message.is_group
            || in_group(&message.metadata)
            || message.metadata.get(PROACTIVE).is_some_and(|v| v == "1")
            || message.user_id.is_empty()
            || self.proactive_on(&message.channel) != Some(true)
        {
            return;
        }
        let Some(cases) = self.cases.as_ref() else {
            return; // outside `agent serve`
        };
        let key = case_key(&message.channel, &message.conversation_id);
        let result: anyhow::Result<()> = async {
            let patch = patch_of(&[("replied_at", json!(message.at)), ("unanswered", json!(0))]);
            if cases.wake_for(PLUGIN_NAME, KIND, &key, Some(patch)).await? {
                return Ok(());
            }
            let state = FollowUpCase {
                channel: message.channel.clone(),
                conversation_id: message.conversation_id.clone(),
                user_id: message.user_id.clone(),
                replied_at: message.at,
                judged_at: None,
                state: State::Done,
                reason: String::new(),
                next_at: None,
                paused_until: None,
                sending_at: None,
                last_sent_at: None,
                unanswered: 0,
                looks: 0,
                retries: 0,
            };
            cases
                .open_for(
                    PLUGIN_NAME,
                    KIND,
                    &key,
                    &message.channel,
                    &message.conversation_id,
                    &message.user_id,
                    serde_json::to_value(&state)?,
                )
                .await?;
            Ok(())
        }
        .await;
        if let Err(err) = result {
            // The answer is out; a follow-up missed is not worth failing it.
            tracing::warn!(error = %err, "the follow-up of a chat was not opened");
        }
    }

    /// Waits until the customer has been silent long enough since the last answer or message.
    pub async fn quiet(&self, case: &FollowUpCase, now: DateTime<Utc>) -> CaseDecision {
        if let Some(decision) = self.channel_gate(case, "quiet", now) {
            return decision;
        }
        let policy = &self.settings.policy;
        let mut patch = Map::new();
        if let Some(sending) = case.sending_at {
            patch = patch_of(&[("last_sent_at", json!(sending)), ("sending_at", Value::Null)]);
        }
        let since = case.replied_at.max(case.sending_at.unwrap_or(case.replied_at));
        if now < since + policy.quiet_after {
            return CaseDecision {
                next: Some("quiet".to_string()),
                wait_for: Some(WaitFor::Clock),
                wake_at: Some(since + policy.quiet_after),
                patch,
                ..CaseDecision::default()
            };
        }
        if now - since > policy.quiet_after + policy.max_age {
            return CaseDecision {
                done: Some("Im quá lâu trước khi được xét (dịch vụ dừng?): bỏ.".to_string()),
                patch,
                ..CaseDecision::default()
            };
        }
        CaseDecision {
            next: Some("judge".to_string()),
            patch,
            ..CaseDecision::default()
        }
    }

    /// Reads the conversation and asks what state the customer is in; the limits make the rest.
    pub async fn judge(
        &self,
        case: &FollowUpCase,
        now: DateTime<Utc>,
    ) -> anyhow::Result<CaseDecision> {
        let policy = &self.settings.policy;
        let history = self
            .history
            .as_ref()
            .context("the chat history is not available to the follow-up")?;
        let messages = history
            .read(&case.channel, &case.conversation_id, HISTORY)
            .await?;
        let transcript = render_transcript(&messages, policy);
        if last_words(&transcript).iter().any(|text| asks_to_stop(text)) {
            return Ok(CaseDecision {
                stop: Some(STOP_WORDS.to_string()),
                patch: patch_of(&[
                    ("judged_at", json!(now)),
                    ("state", json!(State::HardDecline.as_str())),
                ]),
                ..CaseDecision::default()
            });
        }
        let text = judged_text(&transcript, now, policy);
        let (verdict, how) = match self.verdict(case, &text).await {
            Ok(judged) => judged,
            // Not an error of the case: three of those would end it before the day is over.
            Err(err) if err.is::<TokenBudgetSpentError>() => {
                return Ok(CaseDecision {
                    next: Some("quiet".to_string()),
                    wait_for: Some(WaitFor::Clock),
                    wake_at: Some(next_day(now, policy)),
                    note: "token_budget".to_string(),
                    ..CaseDecision::default()
                });
            }
            Err(err) => return Err(err),
        };
        let outcome = decide(&verdict, now, case.last_sent_at, policy);
        let patch = patch_of(&[
            ("judged_at", json!(now)),
            ("state", json!(outcome.state.as_str())),
            ("reason", json!(outcome.reason)),
            ("next_at", at_value(outcome.next_at)),
            ("paused_until", at_value(outcome.paused_until)),
        ]);
        let why = truncate_chars(
            format!("{}: {}", outcome.state.as_str(), outcome.reason).trim(),
            MAX_REASON_CHARS,
        );
        let mut decision = CaseDecision {
            patch,
            note: how,
            ..CaseDecision::default()
        };
        if outcome.stopped {
            decision.stop = Some(why);
        } else if outcome.next_at.is_none() {
            decision.done = Some(why);
        } else {
            decision.next = Some("check".to_string());
        }
        Ok(decision)
    }

    /// Right before a message: is the channel still followed up, has the customer written since the
    /// judgement, is it time, are the hours, the gap and the day's cap kept.
    pub async fn check(
        &self,
        case: &FollowUpCase,
        now: DateTime<Utc>,
    ) -> anyhow::Result<CaseDecision> {
        if let Some(decision) = self.channel_gate(case, "check", now) {
            return Ok(decision);
        }
        let policy = &self.settings.policy;
        if case.judged_at.is_some_and(|judged| case.replied_at > judged) {
            return Ok(CaseDecision {
                next: Some("quiet".to_string()),
                patch: patch_of(&[("next_at", Value::Null)]),
                note: "the customer wrote before the appointment".to_string(),
                ..CaseDecision::default()
            });
        }
        let Some(next_at) = case.next_at else {
            return Ok(CaseDecision {
                done: Some("Không còn hẹn.".to_string()),
                ..CaseDecision::default()
            });
        };
        if now - next_at > policy.max_late {
            return Ok(CaseDecision {
                done: Some("Hẹn quá hạn, bỏ.".to_string()),
                ..CaseDecision::default()
            });
        }
        let at = send_at(now, next_at, case.paused_until, case.last_sent_at, policy);
        if at > now {
            return Ok(CaseDecision {
                next: Some("check".to_string()),
                wait_for: Some(WaitFor::Clock),
                wake_at: Some(at),
                ..CaseDecision::default()
            });
        }
        let room = self
            .cases()?
            .room_today(PLUGIN_NAME, KIND, &case.channel, &case.user_id)
            .await?;
        if room <= 0 {
            return Ok(CaseDecision {
                next: Some("check".to_string()),
                wait_for: Some(WaitFor::Clock),
                wake_at: Some(next_day(now, policy)),
                note: "daily_cap".to_string(),
                ..CaseDecision::default()
            });
        }
        // Again: it may have been switched off while the day's cap was read.
        if let Some(decision) = self.channel_gate(case, "check", now) {
            return Ok(decision);
        }
        Ok(CaseDecision {
            next: Some("write".to_string()),
            patch: patch_of(&[("sending_at", json!(now))]),
            ..CaseDecision::default()
        })
    }

    /// Jev's judgement when it is on and sure, else the chat model's; and who judged, for the log.
    async fn verdict(&self, case: &FollowUpCase, text: &str) -> anyhow::Result<(Verdict, String)> {
        let mut note = "jev off".to_string();
        let judge = if self.settings.judge_with_jev {
            self.services.judge()
        } else {
            None
        };
        if let Some(judge) = judge {
            if judge.ready().await {
                match judge
                    .ask(&[json!(text)], &jev_question(), self.settings.jev_timeout_s)
                    .await
                {
                    Ok(answers) => match answers.first() {
                        Some(answer) => {
                            let (verdict, why) =
                                read_jev(answer, self.settings.jev_min_confidence);
                            if let Some(verdict) = verdict {
                                return Ok((verdict, format!("jev: {why}")));
                            }
                            note = format!("jev: {why}");
                        }
                        None => note = "jev: unreadable".to_string(),
                    },
                    Err(err) => note = format!("jev: {}", err.0),
                }
            } else {
                note = "jev: not ready".to_string();
            }
        }
        let request = LlmRequest {
            system: SYSTEM_PROMPT.to_string(),
            messages: vec![Message::user(text)],
            tools: Vec::new(),
            max_output_tokens: 400,
            reasoning: Some(ReasoningEffort::Off),
        };
        let session_id = session_id_for(PLUGIN_NAME, &case.channel, &case.conversation_id, 0)?;
        let meter = self.services.token_meter();
        if let Some(meter) = &meter {
            meter.check(&session_id).await?;
        }
        let started_at = Utc::now();
        let model = self.models.current().await?;
        let result = model.complete(&request, None).await?;
        if let Some(meter) = &meter {
            let usage = result.message.usage.clone().unwrap_or_default();
            meter.record(&session_id, started_at, 1, usage).await;
        }
        let verdict = match parse_verdict(&result.message.text()) {
            Some(verdict) => verdict,
            None => {
                tracing::warn!("follow-up judgement unreadable; taken as done");
                Verdict::of(State::Done, "Không đọc được phán đoán của AI.")
            }
        };
        Ok((verdict, format!("{note}; model")))
    }
}

/// The observer that opens and wakes the case on the agent's answers.
pub struct FollowUpObserver {
    follow_ups: Arc<FollowUps>,
}

impl FollowUpObserver {
    /// Observes for `follow_ups`.
    pub fn new(follow_ups: Arc<FollowUps>) -> Self {
        Self { follow_ups }
    }
}

#[async_trait]
impl MessageObserver for FollowUpObserver {
    async fn observe(&self, message: &ObservedMessage) -> anyhow::Result<()> {
        self.follow_ups.heard(message).await;
        Ok(())
    }
}

/// Which code node a runner drives.
#[derive(Debug, Clone, Copy)]
enum NodeKind {
    Quiet,
    Judge,
    Check,
}

struct FollowUpNode {
    follow_ups: Arc<FollowUps>,
    kind: NodeKind,
}

#[async_trait]
impl CaseCodeNodeRunner for FollowUpNode {
    async fn run(&self, state: &Value, now: DateTime<Utc>) -> anyhow::Result<CaseDecision> {
        let case = FollowUpCase::from_state(state)?;
        match self.kind {
            NodeKind::Quiet => Ok(self.follow_ups.quiet(&case, now).await),
            NodeKind::Judge => self.follow_ups.judge(&case, now).await,
            NodeKind::Check => self.follow_ups.check(&case, now).await,
        }
    }
}

fn code_node(follow_ups: &Arc<FollowUps>, id: &str, kind: NodeKind) -> CaseNode {
    CaseNode::Code {
        id: id.to_string(),
        runner: Arc::new(FollowUpNode {
            follow_ups: follow_ups.clone(),
            kind,
        }),
    }
}

fn edge(src: &str, dst: &str, counter: Option<&str>, on: EdgeOn) -> Edge {
    Edge {
        src: src.to_string(),
        dst: dst.to_string(),
        when: None,
        counter: counter.map(str::to_string),
        on,
    }
}

/// The initial state the engine shows for a case before `open_for` fills the chat in.
fn initial_state() -> Value {
    json!({
        "channel": "",
        "conversation_id": "",
        "user_id": "",
        "replied_at": null,
        "judged_at": null,
        "state": State::Done.as_str(),
        "reason": "",
        "next_at": null,
        "paused_until": null,
        "sending_at": null,
        "last_sent_at": null,
        "unanswered": 0,
        "looks": 0,
        "retries": 0,
    })
}

/// `quiet` → `judge` → `check` → `write`; back to `quiet` after a message (`unanswered`, two end
/// the case), when the customer wrote first, or when the day's tokens are spent (`looks`); a send that raised goes back through `check`.
pub fn follow_up_case(follow_ups: Arc<FollowUps>) -> CaseSpec {
    let policy = follow_ups.settings.policy.clone();
    let mut counters = BTreeMap::new();
    counters.insert("unanswered".to_string(), 2);
    counters.insert("looks".to_string(), 50);
    counters.insert("retries".to_string(), 3);
    CaseSpec {
        kind: KIND.to_string(),
        initial_state: initial_state(),
        state_fields: STATE_FIELDS.iter().map(|f| (*f).to_string()).collect(),
        goal: Arc::new(|_: &Value| {
            "Khách im lặng được nhắn lại một lần đúng lúc nếu còn quan tâm, không thì để yên"
                .to_string()
        }),
        triggers: vec![
            Trigger {
                kind: TriggerKind::Clock,
                event: None,
            },
            Trigger {
                kind: TriggerKind::Event,
                event: Some(EVENT.to_string()),
            },
        ],
        start: "quiet".to_string(),
        nodes: vec![
            code_node(&follow_ups, "quiet", NodeKind::Quiet),
            code_node(&follow_ups, "judge", NodeKind::Judge),
            code_node(&follow_ups, "check", NodeKind::Check),
            CaseNode::Turn {
                id: "write".to_string(),
                instruction: Arc::new(|state: &Value, _now: DateTime<Utc>| {
                    let kind = state
                        .get("state")
                        .and_then(Value::as_str)
                        .and_then(State::parse)
                        .unwrap_or_default();
                    let reason = state.get("reason").and_then(Value::as_str).unwrap_or("");
                    instruction_for(kind, reason)
                }),
                look_again: Some(policy.quiet_after),
            },
        ],
        edges: vec![
            edge("quiet", "judge", None, EdgeOn::Ok),
            edge("quiet", "quiet", Some("looks"), EdgeOn::Ok),
            edge("judge", "check", None, EdgeOn::Ok),
            edge("judge", "quiet", Some("looks"), EdgeOn::Ok),
            edge("judge", "quiet", Some("retries"), EdgeOn::Error),
            edge("check", "write", None, EdgeOn::Ok),
            edge("check", "check", Some("looks"), EdgeOn::Ok),
            edge("check", "quiet", Some("looks"), EdgeOn::Ok),
            edge("write", "quiet", Some("unanswered"), EdgeOn::Ok),
            edge("write", "check", Some("retries"), EdgeOn::Error),
        ],
        verify: Arc::new(|_: &Value| {
            "agent_case_event: phán đoán và tin đã gửi; cuộc chat: khách trả lời sau tin".to_string()
        }),
        stop: StopRules {
            max_turns: 4,
            max_proactive: 4,
            // The longest pause and then the furthest appointment still fall inside the case's life.
            max_age: policy.max_pause + policy.max_after,
            counters,
        },
        budget: Budget {
            per_person_per_day: 1,
        },
        stop_if: Some(Arc::new(|_: &Value, text: &str| {
            asks_to_stop(text).then(|| STOP_WORDS.to_string())
        })),
    }
}
