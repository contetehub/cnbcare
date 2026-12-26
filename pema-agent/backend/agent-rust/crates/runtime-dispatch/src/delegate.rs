//! Cổng giao việc giữa các nhân sự (`RoleDelegator`).
//!
//! Lượt con chạy ngay trong future của lời gọi công cụ, dùng chỗ chạy của lượt cha: không qua
//! hàng đợi nên không giữ thêm chỗ, và lượt cha bị bỏ thì lượt con dừng theo. Câu trả lời chỉ
//! về cho code gọi, không giao ra kênh nào. Nhân sự và kênh con là dữ liệu của bảng nhân sự
//! (H2, L4); mọi điều kiện kiểm lại ngay trước khi chạy (H5).

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{Duration, Instant};

use agent_proto::{
    session_id_for, DelegateError, DelegateReply, ModelError, RoleBrief, RoleDelegator, RoleTable,
    RunTurnInput, ToolContext, TraceStop, Tracer, TurnRunnerPort, TurnTrace, Usage,
    DELEGATE_HARD_S, MAX_DELEGATE_TASK_CHARS,
};
use async_trait::async_trait;
use chrono::Utc;
use runtime_store::PostgresSessionStore;
use tracing::warn;
use uuid::Uuid;

use crate::dispatcher::OverBudgetHook;
use crate::ingress::{InMemorySessionLocks, SessionLockProvider};
use crate::live::LiveAgent;

/// Số việc tối đa một lượt cha được giao (H3).
pub const MAX_DELEGATIONS_PER_TURN: u32 = 3;
/// Chừa lại cho câu trả lời cuối của lượt cha (giây).
pub const PARENT_RESERVE_S: f64 = 30.0;
/// Còn ít hơn chừng này thì không bắt đầu (giây).
pub const MIN_DELEGATE_S: f64 = 20.0;
/// `max_turn_s` của lượt con = giới hạn × tỉ lệ này, để lượt con tự kết thúc trước khi bị cắt.
pub const DELEGATE_SOFT_RATIO: f64 = 0.8;
/// Mục đếm cũ hơn chừng này thì bỏ; dài hơn mọi lượt cha.
const COUNT_KEEP: Duration = Duration::from_secs(3600);
/// Chờ ghi dòng sổ của lượt bị cắt tối đa chừng này, để câu báo hết giờ vẫn kịp về lượt cha.
const TIMEOUT_TRACE_WAIT: Duration = Duration::from_secs(2);
/// Lời dặn theo lượt, không vào lời nhắc hệ thống (H9).
const DELEGATED_NOTE: &str = "Việc này do một nhân sự khác giao, không phải khách nhắn. Bạn không hỏi lại được: \
thiếu thông tin thì nói rõ thiếu gì rồi dừng. Chỉ làm việc trong tin mới nhất; việc cũ chưa có câu trả lời là đã \
bị dừng, không tự làm tiếp. Trả lời ngắn cho người giao: đã làm gì, kết quả thật, còn gì chưa xong.";

/// (tenant, phiên cha, tin cha).
type ParentTurnKey = (String, String, String);

pub struct NestedTurnDelegator {
    live: LiveAgent,
    runner: Arc<dyn TurnRunnerPort>,
    sessions: Arc<PostgresSessionStore>,
    over_budget: OverBudgetHook,
    tracer: Arc<dyn Tracer>,
    /// Khóa trong tiến trình là đủ: phiên con gắn với đúng một phiên cha, mà phiên cha đã có
    /// khóa Postgres. Khóa này tự mở khi future bị bỏ giữa chừng.
    locks: InMemorySessionLocks,
    /// Lượt cha -> (lúc bắt đầu đếm, số việc đã giao).
    counts: StdMutex<HashMap<ParentTurnKey, (Instant, u32)>>,
}

impl NestedTurnDelegator {
    pub fn new(
        live: LiveAgent,
        runner: Arc<dyn TurnRunnerPort>,
        sessions: Arc<PostgresSessionStore>,
        over_budget: OverBudgetHook,
        tracer: Arc<dyn Tracer>,
    ) -> Self {
        Self {
            live,
            runner,
            sessions,
            over_budget,
            tracer,
            locks: InMemorySessionLocks::new(),
            counts: StdMutex::new(HashMap::new()),
        }
    }

    /// Đếm thêm một việc cho lượt cha, trả số thứ tự của việc đó; `None` khi đã đủ trần.
    /// Hàm đồng bộ để `Mutex` không bao giờ bị giữ qua `.await`.
    fn count_one(&self, key: ParentTurnKey) -> Option<u32> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        counts.retain(|_, (since, _)| since.elapsed() < COUNT_KEEP);
        let (_, used) = counts.entry(key).or_insert_with(|| (Instant::now(), 0));
        if *used >= MAX_DELEGATIONS_PER_TURN {
            return None;
        }
        *used += 1;
        Some(*used)
    }
}

/// Cấp dưới giao được từ `channel`, theo thứ tự khai.
fn briefs(table: &RoleTable, channel: &str) -> Vec<RoleBrief> {
    let Some(parent) = table.pick(channel, false) else {
        return Vec::new();
    };
    parent
        .spec
        .delegates
        .iter()
        .filter_map(|d| table.delegate_of(channel, &d.role))
        .map(|(entry, d)| RoleBrief {
            role: d.role.clone(),
            title: entry.spec.title.clone(),
        })
        .collect()
}

fn not_allowed(table: Option<&RoleTable>, channel: &str, role: &str) -> DelegateError {
    let names: Vec<String> = table
        .map(|t| briefs(t, channel))
        .unwrap_or_default()
        .into_iter()
        .map(|b| b.role)
        .collect();
    DelegateError::NotAllowed {
        role: role.to_string(),
        allowed: if names.is_empty() {
            "không có ai".to_string()
        } else {
            names.join(", ")
        },
    }
}

#[async_trait]
impl RoleDelegator for NestedTurnDelegator {
    fn targets(&self, ctx: &ToolContext) -> Vec<RoleBrief> {
        let Some(channel) = ctx.channel.as_deref() else {
            return Vec::new();
        };
        self.live
            .current()
            .roles
            .as_deref()
            .map(|table| briefs(table, channel))
            .unwrap_or_default()
    }

    async fn delegate(
        &self,
        ctx: &ToolContext,
        role: &str,
        task: &str,
    ) -> Result<DelegateReply, DelegateError> {
        // 1. Chỉ lượt trả lời trong chat riêng. Lượt con luôn có `is_group = false`, nên phải chặn
        // nhóm ở đây, không thì giao việc sẽ lách được chỗ chặn nhóm của công cụ Zalo.
        let start = tokio::time::Instant::now();
        let started_at = Utc::now();
        if ctx.is_proactive || ctx.is_group || ctx.case_turn_key.is_some() {
            return Err(DelegateError::NotHere);
        }
        let (Some(channel), Some(message_id)) = (ctx.channel.as_deref(), ctx.message_id.as_deref())
        else {
            return Err(DelegateError::NotHere);
        };

        // 2. Lời giao việc.
        let task = task.trim();
        if task.is_empty() || task.chars().count() > MAX_DELEGATE_TASK_CHARS {
            return Err(DelegateError::BadTask(MAX_DELEGATE_TASK_CHARS));
        }

        // 3. Chỉ giao cho cấp dưới đã khai.
        let snap = self.live.current();
        let table = snap.roles.as_deref();
        let Some((entry, target)) = table.and_then(|t| t.delegate_of(channel, role)) else {
            return Err(not_allowed(table, channel, role));
        };
        let title = entry.spec.title.clone();
        let child_channel = target.channel.clone();

        // 4. Kênh con phải thật sự ra đúng nhân sự đó.
        let setup = snap.for_turn(&child_channel, false);
        if setup.role.as_deref() != Some(role) {
            return Err(not_allowed(table, channel, role));
        }

        // 5. Thời gian còn lại của lượt cha (`ctx.now` là lúc lượt cha bắt đầu).
        let mut limit = DELEGATE_HARD_S;
        if let Some(max_turn_s) = snap.loop_config.max_turn_s.filter(|m| *m > 0.0) {
            let spent = (Utc::now() - ctx.now).as_seconds_f64();
            limit = limit.min(max_turn_s - spent - PARENT_RESERVE_S);
        }
        if limit < MIN_DELEGATE_S {
            return Err(DelegateError::NoTime);
        }

        // 6. Cùng cuộc chat cha thì cùng phiên con, để cấp dưới nhớ các việc giao trước.
        let child_session = session_id_for(&ctx.agent, &child_channel, &ctx.session_id, 0)
            .map_err(|err| {
                warn!(role, error = %err, "delegated turn has no valid session id");
                DelegateError::Failed("session".to_string())
            })?;

        // 7. Mỗi phiên con một lượt; giữ khóa tới hết hàm.
        let _lock = self
            .locks
            .acquire(&ctx.tenant_id, &child_session, Some(Duration::ZERO))
            .await
            .map_err(|_| DelegateError::Busy)?;

        // 8. H6: trần token trong ngày. Không đọc được sổ thì không chạy.
        match (self.over_budget)(ctx.tenant_id.clone(), child_session.clone()).await {
            Ok(None) => {}
            Ok(Some(reason)) => {
                warn!(session_id = %child_session, reason = %reason, "delegated turn not run: token budget spent");
                return Err(DelegateError::Budget);
            }
            Err(err) => {
                warn!(session_id = %child_session, error = %err, "delegated turn not run: token budget unreadable");
                return Err(DelegateError::Failed("budget".to_string()));
            }
        }

        // 9. H3: trần số việc của một lượt cha.
        let key = (
            ctx.tenant_id.clone(),
            ctx.session_id.clone(),
            message_id.to_string(),
        );
        let Some(n) = self.count_one(key) else {
            return Err(DelegateError::Limit(MAX_DELEGATIONS_PER_TURN));
        };

        // 10. Mở phiên con, để trang Phiên chat thấy đúng kênh và người.
        if let Err(err) = self
            .sessions
            .open_session(
                &ctx.tenant_id,
                &child_session,
                Some(&child_channel),
                ctx.user_id.as_deref(),
            )
            .await
        {
            warn!(session_id = %child_session, error = %err, "delegated session not opened");
            return Err(DelegateError::Failed("session".to_string()));
        }

        // 11. Chạy lượt con ngay tại đây; hạn tính từ đầu hàm, gồm cả các bước kiểm.
        let mut loop_config = snap.loop_config.clone();
        loop_config.max_turn_s = Some(limit * DELEGATE_SOFT_RATIO);
        let mut extra_instructions = setup.extra_instructions;
        extra_instructions.push(DELEGATED_NOTE.to_string());
        let input = RunTurnInput {
            tenant_id: ctx.tenant_id.clone(),
            agent: ctx.agent.clone(),
            session_id: child_session.clone(),
            user_id: ctx.user_id.clone(),
            channel: Some(child_channel.clone()),
            conversation_id: Some(ctx.session_id.clone()),
            is_group: false,
            sender_name: None,
            account_owner_name: None,
            message_id: Some(format!("{message_id}#d{n}")),
            user_text: task.to_string(),
            now: Utc::now(),
            is_proactive: false,
            case_turn_key: None,
            trusted: None,
            env: setup.env,
            section_names: snap.section_names.clone(),
            loop_config,
            allowed_tools: setup.allowed_tools,
            turn_graph: setup.turn_graph,
            extra_instructions,
        };
        let outcome = tokio::time::timeout_at(
            start + Duration::from_secs_f64(limit),
            self.runner.run_turn(input, None),
        )
        .await;

        // 12. Kết quả về cho lượt cha.
        match outcome {
            Ok(Ok(result)) => Ok(DelegateReply {
                role: role.to_string(),
                title,
                session_id: child_session,
                turn_id: result.trace.turn_id,
                text: result.text,
                stop: result.trace.stop,
                steps: result.trace.steps,
            }),
            Ok(Err(err)) => {
                warn!(session_id = %child_session, role, error = %err, "delegated turn failed");
                let kind = err
                    .downcast_ref::<ModelError>()
                    .map_or_else(|| "error".to_string(), |me| me.kind.to_string());
                Err(DelegateError::Failed(kind))
            }
            Err(_) => {
                // Lượt bị cắt không tự ghi sổ được, nên cổng ghi thay một dòng.
                let trace = TurnTrace {
                    turn_id: Uuid::new_v4().to_string(),
                    tenant_id: ctx.tenant_id.clone(),
                    session_id: child_session,
                    user_id: ctx.user_id.clone(),
                    channel: Some(child_channel),
                    started_at,
                    duration_s: start.elapsed().as_secs_f64(),
                    stop: TraceStop::Error,
                    steps: 0,
                    usage: Usage::default(),
                    compactions: 0,
                    error_kind: Some("timeout".to_string()),
                    events: Vec::new(),
                };
                warn!(session_id = %trace.session_id, role, limit_s = limit, "delegated turn timed out");
                match tokio::time::timeout(TIMEOUT_TRACE_WAIT, self.tracer.record(&trace)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        warn!(session_id = %trace.session_id, error = %err, "timed out delegated turn not recorded");
                    }
                    Err(_) => {
                        warn!(session_id = %trace.session_id, "timed out delegated turn not recorded in time");
                    }
                }
                Err(DelegateError::Timeout(limit.round() as u32))
            }
        }
    }
}
