/** "Kênh nhận gì": preview all 5 scope ranks, contact persona and memory/autonomy policy for a channel/role/peer. */
import { useState } from "react";

import { messageOf, skills } from "../client";
import {
  AUTONOMY_LABEL,
  KIND_LABEL,
  MEMORY_ACCESS_LABEL,
  PERSONA_MODE_LABEL,
  ROLE_OPTIONS,
  type Tone,
  rankLabel,
  roleLabel,
  scopesSummary,
} from "../logic";
import { ui } from "../sdk";
import type { Choices, ContactPersona, Effective } from "../types";

function autonomyText(value: string): string {
  return Object.entries(AUTONOMY_LABEL).find(([key]) => key === value)?.[1] ?? value;
}

function autonomyTone(value: string): Tone {
  if (value === "auto") return "success";
  if (value === "draft_sensitive") return "warning";
  if (value === "draft_all") return "danger";
  return "neutral";
}

function FlagBadge({ label, allowed }: { label: string; allowed: boolean }) {
  return (
    <ui.Badge tone={allowed ? "success" : "neutral"}>
      {label}: {allowed ? "Cho phép" : "Chặn"}
    </ui.Badge>
  );
}

function PersonaSummaryCard({ persona }: { persona: ContactPersona }) {
  const pronouns =
    persona.self_pronoun || persona.peer_pronoun
      ? `${persona.self_pronoun || "—"} / ${persona.peer_pronoun || "—"}`
      : "Chưa thiết lập";
  return (
    <ui.Card title="Bản thể liên hệ">
      <div className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-body font-medium text-heading">{persona.display_name || persona.peer_id}</span>
          <ui.Badge tone="info">{roleLabel(persona.group_role)}</ui.Badge>
          <ui.Badge>{PERSONA_MODE_LABEL[persona.persona_mode]}</ui.Badge>
          {persona.is_group && <ui.Badge>Nhóm chat</ui.Badge>}
          {persona.role_locked && <ui.Badge tone="warning">Đã khóa nhóm</ui.Badge>}
          {persona.dirty && <ui.Badge tone="warning">Cần đồng bộ lại</ui.Badge>}
        </div>
        <dl className="grid gap-2 text-small sm:grid-cols-2 lg:grid-cols-3">
          <div className="rounded-tile border border-line bg-tile px-3 py-2">
            <dt className="text-label text-ink-soft">Peer ID</dt>
            <dd className="break-all text-ink">{persona.peer_id}</dd>
          </div>
          <div className="rounded-tile border border-line bg-tile px-3 py-2">
            <dt className="text-label text-ink-soft">Xưng hô (mình / đối phương)</dt>
            <dd className="text-ink">{pronouns}</dd>
          </div>
          <div className="rounded-tile border border-line bg-tile px-3 py-2">
            <dt className="text-label text-ink-soft">Quyền tự quyết</dt>
            <dd className="text-ink">{AUTONOMY_LABEL[persona.autonomy]}</dd>
          </div>
          <div className="rounded-tile border border-line bg-tile px-3 py-2">
            <dt className="text-label text-ink-soft">Truy cập trí nhớ</dt>
            <dd className="text-ink">{MEMORY_ACCESS_LABEL[persona.memory_access]}</dd>
          </div>
          <div className="rounded-tile border border-line bg-tile px-3 py-2">
            <dt className="text-label text-ink-soft">Tin nhắn đã học</dt>
            <dd className="text-ink">
              Chủ tài khoản {persona.own_msg_count} · Đối phương {persona.inbound_msg_count}
            </dd>
          </div>
          {persona.user_id && persona.user_id !== persona.peer_id && (
            <div className="rounded-tile border border-line bg-tile px-3 py-2">
              <dt className="text-label text-ink-soft">User ID</dt>
              <dd className="break-all text-ink">{persona.user_id}</dd>
            </div>
          )}
        </dl>
        {persona.persona_summary && (
          <div className="rounded-tile border border-line bg-tile p-3 text-small whitespace-pre-wrap text-ink">
            {persona.persona_summary}
          </div>
        )}
      </div>
    </ui.Card>
  );
}

function PolicySummaryCard({ policy }: { policy: NonNullable<Effective["policy"]> }) {
  return (
    <ui.Card title="Vách ngăn Memory & Quyền tự quyết">
      <div className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <ui.Badge tone="info">Nhóm: {roleLabel(policy.group_role)}</ui.Badge>
          <ui.Badge tone={autonomyTone(policy.autonomy)}>Quyền tự quyết: {autonomyText(policy.autonomy)}</ui.Badge>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <FlagBadge label="Trí nhớ agent" allowed={policy.allow_agent_memory} />
          <FlagBadge label="Trí nhớ người dùng" allowed={policy.allow_user_memory} />
          <FlagBadge label="Kho tri thức (KB)" allowed={policy.allow_kb} />
          <FlagBadge label="Kịch bản" allowed={policy.allow_scenarios} />
        </div>
        {policy.allow_kb && (
          <p className="text-small text-ink-soft">
            {policy.kb_doc_prefixes.length > 0
              ? `Tiền tố tài liệu KB được phép: ${policy.kb_doc_prefixes.join(", ")}`
              : "Được phép đọc toàn bộ tài liệu KB."}
          </p>
        )}
      </div>
    </ui.Card>
  );
}

export function EffectivePage({ choices }: { choices: Choices }) {
  const [channel, setChannel] = useState("");
  const [groupRole, setGroupRole] = useState("");
  const [peerId, setPeerId] = useState("");
  const [result, setResult] = useState<Effective | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  async function look() {
    setBusy(true);
    setError("");
    try {
      const ch = channel.trim();
      const role = groupRole.trim();
      const peer = peerId.trim();
      setResult(
        await skills.effective({
          channel: ch || undefined,
          group_role: role || undefined,
          user_id: peer || undefined,
          conversation_id: peer || undefined,
        }),
      );
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-4">
      <ui.PageHeader
        title="Kênh nhận gì"
        subtitle="Chọn kênh, nhóm quan hệ và peer (nếu có) để xem các mục áp dụng đủ 5 bậc phạm vi, theo thứ tự agent đọc: chung trước, riêng sau."
      />
      <div className="grid gap-2 md:grid-cols-[1fr_1fr_1fr_auto] md:items-end">
        <div>
          <ui.Field label="Kênh" hint="Để trống để xem phần áp dụng cho cả agent.">
            <ui.Input
              list="skills-channels"
              placeholder="ví dụ zalo-123"
              value={channel}
              onChange={(event) => setChannel(event.target.value)}
            />
          </ui.Field>
          <datalist id="skills-channels">
            {choices.channels.map((name) => (
              <option key={name} value={name} />
            ))}
          </datalist>
        </div>
        <div>
          <ui.Field label="Nhóm quan hệ" hint="Tùy chọn để xem bậc 3 và vách ngăn Memory.">
            <ui.Input
              list="skills-roles"
              placeholder="ví dụ customer, staff"
              value={groupRole}
              onChange={(event) => setGroupRole(event.target.value)}
            />
          </ui.Field>
          <datalist id="skills-roles">
            {ROLE_OPTIONS.map((role) => (
              <option key={role.value} value={role.value}>
                {role.label}
              </option>
            ))}
          </datalist>
        </div>
        <div>
          <ui.Field label="Peer ID (user_id / conversation_id)" hint="Tùy chọn để xem bậc 4 và bản thể liên hệ.">
            <ui.Input
              placeholder="ví dụ zalo:123456 hoặc user_id"
              value={peerId}
              onChange={(event) => setPeerId(event.target.value)}
            />
          </ui.Field>
        </div>
        <div className="md:pb-6">
          <ui.Button busy={busy} onClick={() => void look()}>
            Xem
          </ui.Button>
        </div>
      </div>
      {error && <ui.Notice tone="danger">{error}</ui.Notice>}
      {result && (
        <>
          <ui.Card title={result.channel ? `Kênh ${result.channel}` : "Cả agent"}>
            {(result.plugin || result.group_role || result.peer_id) && (
              <div className="mb-3 flex flex-wrap items-center gap-2 text-small text-ink-soft">
                {result.plugin && <ui.Badge>Plugin: {result.plugin}</ui.Badge>}
                {result.group_role && <ui.Badge tone="info">Nhóm: {roleLabel(result.group_role)}</ui.Badge>}
                {result.peer_id && <ui.Badge>Peer: {result.peer_id}</ui.Badge>}
              </div>
            )}
            {result.items.length === 0 && <ui.Empty>Ngữ cảnh này chưa nhận mục nào.</ui.Empty>}
            <ol className="space-y-1.5">
              {result.items.map((item, index) => (
                <li key={item.id} className="flex flex-wrap items-center gap-2 text-body text-ink">
                  <span className="text-small text-ink-soft">{index + 1}.</span>
                  <span className="font-medium text-heading">{item.name}</span>
                  <ui.Badge>{KIND_LABEL[item.kind]}</ui.Badge>
                  <ui.Badge tone="info">{rankLabel(item.rank)}</ui.Badge>
                  <span className="text-small text-ink-soft">{scopesSummary(item.scopes)}</span>
                </li>
              ))}
            </ol>
          </ui.Card>
          {result.contact_persona && <PersonaSummaryCard persona={result.contact_persona} />}
          {result.policy && <PolicySummaryCard policy={result.policy} />}
          {result.text && (
            <ui.Card title="Văn bản agent nhận ở mỗi câu hỏi">
              <pre className="max-h-[32rem] overflow-auto rounded-tile border border-line bg-tile p-3 text-small whitespace-pre-wrap text-ink">
                {result.text}
              </pre>
            </ui.Card>
          )}
        </>
      )}
    </div>
  );
}
