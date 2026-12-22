/** "Đa bản thể & Vách ngăn": danh bạ bản thể theo từng liên hệ và chính sách vách ngăn Memory/tự quyết theo 6 nhóm quan hệ. */
import { useCallback, useEffect, useMemo, useState } from "react";

import { messageOf, skills } from "../client";
import {
  AUTONOMY_LABEL,
  MEMORY_ACCESS_LABEL,
  PERSONA_MODE_LABEL,
  ROLE_OPTIONS,
  formatTime,
  roleLabel,
} from "../logic";
import { Sheet } from "../parts";
import { ui } from "../sdk";
import type {
  AutonomyMode,
  Choices,
  ContactPersona,
  ContactPersonaPatch,
  MemoryAccess,
  PersonaMode,
  RolePolicy,
} from "../types";

type PolicyAutonomy = Exclude<AutonomyMode, "inherit">;

const PERSONA_MODES: readonly PersonaMode[] = ["auto", "manual", "default", "off"];
const MEMORY_ACCESS_MODES: readonly MemoryAccess[] = ["inherit", "full", "kb_only", "social_only", "none"];
const AUTONOMY_MODES: readonly AutonomyMode[] = ["inherit", "auto", "draft_sensitive", "draft_all"];
const POLICY_AUTONOMY_MODES: readonly PolicyAutonomy[] = ["auto", "draft_sensitive", "draft_all"];

const ROLE_FILTER_OPTIONS = [{ value: "", label: "Mọi vai trò" }, ...ROLE_OPTIONS];
const PERSONA_MODE_OPTIONS = PERSONA_MODES.map((value) => ({ value, label: PERSONA_MODE_LABEL[value] }));
const MEMORY_ACCESS_OPTIONS = MEMORY_ACCESS_MODES.map((value) => ({ value, label: MEMORY_ACCESS_LABEL[value] }));
const AUTONOMY_OPTIONS = AUTONOMY_MODES.map((value) => ({ value, label: AUTONOMY_LABEL[value] }));
const POLICY_AUTONOMY_OPTIONS = POLICY_AUTONOMY_MODES.map((value) => ({ value, label: AUTONOMY_LABEL[value] }));

function asPersonaMode(value: string): PersonaMode {
  return PERSONA_MODES.find((mode) => mode === value) ?? "auto";
}

function asMemoryAccess(value: string): MemoryAccess {
  return MEMORY_ACCESS_MODES.find((mode) => mode === value) ?? "inherit";
}

function asAutonomyMode(value: string): AutonomyMode {
  return AUTONOMY_MODES.find((mode) => mode === value) ?? "inherit";
}

function asPolicyAutonomy(value: string): PolicyAutonomy {
  return POLICY_AUTONOMY_MODES.find((mode) => mode === value) ?? "draft_sensitive";
}

function foldSearch(text: string): string {
  return text
    .normalize("NFD")
    .replace(/\p{Mn}/gu, "")
    .replace(/đ/g, "d")
    .replace(/Đ/g, "D")
    .toLowerCase();
}

function parseCsv(raw: string): string[] {
  return raw
    .split(",")
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

function formatPronouns(selfPronoun: string, peerPronoun: string): string {
  const selfText = selfPronoun.trim();
  const peerText = peerPronoun.trim();
  if (!selfText && !peerText) return "Chưa đặt xưng hô";
  return `${selfText || "—"} – ${peerText || "—"}`;
}

function PersonaRow({ persona, onEdit }: { persona: ContactPersona; onEdit: () => void }) {
  const title = persona.display_name.trim() || persona.peer_id;
  const updated = formatTime(persona.updated_at);

  return (
    <li className="space-y-2 rounded-tile border border-line bg-surface p-4">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-body font-bold break-all text-heading">{title}</span>
            {persona.display_name.trim() && persona.display_name.trim() !== persona.peer_id && (
              <span className="text-label break-all text-ink-soft">({persona.peer_id})</span>
            )}
            <ui.Badge>{persona.channel}</ui.Badge>
            <ui.Badge tone="info">{roleLabel(persona.group_role)}</ui.Badge>
            <ui.Badge tone={persona.role_locked ? "warning" : "neutral"}>
              {persona.role_locked ? "Đã khóa vai trò" : "Tự phân loại"}
            </ui.Badge>
          </div>
          <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-small text-ink-soft">
            <span>
              Xưng hô: <strong className="font-medium text-ink">{formatPronouns(persona.self_pronoun, persona.peer_pronoun)}</strong>
            </span>
            <span>
              Tin chủ tài khoản: <strong className="font-medium text-ink">{persona.own_msg_count}</strong>
            </span>
            <span>Chế độ: {PERSONA_MODE_LABEL[persona.persona_mode]}</span>
            <span>Bộ nhớ: {MEMORY_ACCESS_LABEL[persona.memory_access]}</span>
            <span>Tự quyết: {AUTONOMY_LABEL[persona.autonomy]}</span>
          </p>
        </div>
        <ui.Button variant="secondary" onClick={onEdit}>
          Chỉnh sửa
        </ui.Button>
      </div>
      <p className="text-body whitespace-pre-wrap text-ink">
        {persona.persona_summary.trim() || (
          <span className="text-ink-soft">Chưa có tóm tắt giọng điệu.</span>
        )}
      </p>
      {updated && <p className="text-label text-ink-soft">Cập nhật: {updated}</p>}
    </li>
  );
}

function PersonaSheet({
  persona,
  choices,
  onClose,
  onChanged,
}: {
  persona: ContactPersona | null;
  choices: Choices;
  onClose: () => void;
  onChanged: () => void;
}) {
  const isNew = persona === null;
  const defaultRole = ROLE_OPTIONS[0].value;

  const [channel, setChannel] = useState(persona?.channel ?? choices.channels[0] ?? "");
  const [peerId, setPeerId] = useState(persona?.peer_id ?? "");
  const [displayName, setDisplayName] = useState(persona?.display_name ?? "");
  const [groupRole, setGroupRole] = useState(persona?.group_role ?? defaultRole);
  const [roleLocked, setRoleLocked] = useState(persona?.role_locked ?? false);
  const [personaMode, setPersonaMode] = useState<PersonaMode>(persona?.persona_mode ?? "auto");
  const [selfPronoun, setSelfPronoun] = useState(persona?.self_pronoun ?? "");
  const [peerPronoun, setPeerPronoun] = useState(persona?.peer_pronoun ?? "");
  const [personaSummary, setPersonaSummary] = useState(persona?.persona_summary ?? "");
  const [memoryAccess, setMemoryAccess] = useState<MemoryAccess>(persona?.memory_access ?? "inherit");
  const [autonomy, setAutonomy] = useState<AutonomyMode>(persona?.autonomy ?? "inherit");

  const [saving, setSaving] = useState(false);
  const [cloning, setCloning] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const busy = saving || cloning || deleting;
  const trimmedChannel = channel.trim();
  const trimmedPeerId = peerId.trim();

  function applyPersona(next: ContactPersona) {
    setDisplayName(next.display_name);
    setGroupRole(next.group_role);
    setRoleLocked(next.role_locked);
    setPersonaMode(next.persona_mode);
    setSelfPronoun(next.self_pronoun);
    setPeerPronoun(next.peer_pronoun);
    setPersonaSummary(next.persona_summary);
    setMemoryAccess(next.memory_access);
    setAutonomy(next.autonomy);
  }

  async function save() {
    if (!trimmedChannel || !trimmedPeerId) {
      setError("Vui lòng nhập đầy đủ Kênh và Mã liên hệ (peer_id).");
      return;
    }
    setSaving(true);
    setError("");
    setNotice("");
    try {
      const patch: ContactPersonaPatch = {
        display_name: displayName.trim(),
        group_role: groupRole,
        role_locked: roleLocked,
        persona_mode: personaMode,
        self_pronoun: selfPronoun.trim(),
        peer_pronoun: peerPronoun.trim(),
        persona_summary: personaSummary.trim(),
        memory_access: memoryAccess,
        autonomy,
      };
      await skills.savePersona(trimmedChannel, trimmedPeerId, patch);
      onChanged();
      onClose();
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setSaving(false);
    }
  }

  async function reclone() {
    if (!trimmedChannel || !trimmedPeerId) {
      setError("Cần có Kênh và Mã liên hệ (peer_id) để học lại giọng.");
      return;
    }
    setCloning(true);
    setError("");
    setNotice("");
    try {
      const result = await skills.clonePersona({ channel: trimmedChannel, peer_id: trimmedPeerId, force: true });
      if (result.persona) {
        applyPersona(result.persona);
      }
      setNotice("Đã học lại giọng điệu cho liên hệ này.");
      onChanged();
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setCloning(false);
    }
  }

  async function remove() {
    if (!persona) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setDeleting(true);
    setError("");
    setNotice("");
    try {
      await skills.deletePersona(persona.channel, persona.peer_id);
      onChanged();
      onClose();
    } catch (err) {
      setError(messageOf(err));
      setConfirmDelete(false);
    } finally {
      setDeleting(false);
    }
  }

  const sheetTitle = isNew ? "Thêm / Ghép liên hệ" : persona.display_name.trim() || persona.peer_id;

  return (
    <Sheet
      title={sheetTitle}
      onClose={onClose}
      footer={
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            {!isNew && (
              <>
                <ui.Button variant="danger" busy={deleting} disabled={busy && !deleting} onClick={() => void remove()}>
                  {confirmDelete ? "Xác nhận xóa" : "Xóa"}
                </ui.Button>
                {confirmDelete && (
                  <ui.Button variant="secondary" disabled={busy} onClick={() => setConfirmDelete(false)}>
                    Hủy
                  </ui.Button>
                )}
              </>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <ui.Button
              variant="secondary"
              busy={cloning}
              disabled={(busy && !cloning) || !trimmedChannel || !trimmedPeerId}
              onClick={() => void reclone()}
            >
              Học lại giọng người này
            </ui.Button>
            <ui.Button busy={saving} disabled={busy && !saving} onClick={() => void save()}>
              Lưu
            </ui.Button>
          </div>
        </div>
      }
    >
      {error && <ui.Notice tone="danger">{error}</ui.Notice>}
      {notice && <ui.Notice tone="success">{notice}</ui.Notice>}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <ui.Field label="Kênh" hint={isNew ? "Chọn từ danh sách kênh hoặc nhập tên kênh." : undefined}>
          <ui.Input
            list="persona-sheet-channels"
            placeholder="ví dụ: zalo-123"
            value={channel}
            disabled={!isNew || busy}
            onChange={(event) => setChannel(event.target.value)}
          />
          <datalist id="persona-sheet-channels">
            {choices.channels.map((name) => (
              <option key={name} value={name} />
            ))}
          </datalist>
        </ui.Field>

        <ui.Field label="Mã liên hệ (peer_id)" hint={isNew ? "ID người dùng hoặc nhóm trên kênh." : undefined}>
          <ui.Input
            placeholder="ví dụ: user_01 hoặc group_99"
            value={peerId}
            disabled={!isNew || busy}
            onChange={(event) => setPeerId(event.target.value)}
          />
        </ui.Field>
      </div>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <ui.Field label="Tên hiển thị">
          <ui.Input
            placeholder="Tên gợi nhớ của liên hệ"
            value={displayName}
            disabled={busy}
            onChange={(event) => setDisplayName(event.target.value)}
          />
        </ui.Field>

        <ui.Field label="Nhóm quan hệ (vai trò)">
          <ui.Select
            value={groupRole}
            options={ROLE_OPTIONS}
            disabled={busy}
            onChange={(event) => setGroupRole(event.target.value)}
          />
        </ui.Field>
      </div>

      <div className="flex items-center justify-between gap-3 rounded-tile border border-line bg-tile px-3 py-2.5">
        <div>
          <p className="text-small font-medium text-ink">Khóa vai trò</p>
          <p className="text-label text-ink-soft">
            Giữ cố định nhóm quan hệ, không để hệ thống tự phân loại lại. Giọng học tự động chỉ được dùng khi bạn khóa vai trò
            hoặc đổi chế độ, quyền bộ nhớ hay mức tự quyết của liên hệ.
          </p>
        </div>
        <ui.Toggle checked={roleLocked} onChange={setRoleLocked} label="Khóa vai trò" disabled={busy} />
      </div>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <ui.Field label="Chế độ bản thể">
          <ui.Select
            value={personaMode}
            options={PERSONA_MODE_OPTIONS}
            disabled={busy}
            onChange={(event) => setPersonaMode(asPersonaMode(event.target.value))}
          />
        </ui.Field>

        <ui.Field label="Quyền truy cập bộ nhớ">
          <ui.Select
            value={memoryAccess}
            options={MEMORY_ACCESS_OPTIONS}
            disabled={busy}
            onChange={(event) => setMemoryAccess(asMemoryAccess(event.target.value))}
          />
        </ui.Field>

        <ui.Field label="Mức tự quyết">
          <ui.Select
            value={autonomy}
            options={AUTONOMY_OPTIONS}
            disabled={busy}
            onChange={(event) => setAutonomy(asAutonomyMode(event.target.value))}
          />
        </ui.Field>
      </div>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <ui.Field label="Chủ tài khoản xưng (self_pronoun)">
          <ui.Input
            placeholder="ví dụ: em, mình, anh..."
            value={selfPronoun}
            disabled={busy}
            onChange={(event) => setSelfPronoun(event.target.value)}
          />
        </ui.Field>

        <ui.Field label="Gọi đối phương (peer_pronoun)">
          <ui.Input
            placeholder="ví dụ: anh, chị, bạn..."
            value={peerPronoun}
            disabled={busy}
            onChange={(event) => setPeerPronoun(event.target.value)}
          />
        </ui.Field>
      </div>

      <ui.Field label="Tóm tắt giọng điệu (persona_summary)" hint="Mô tả văn phong, nhịp nhắn, cách kết câu khi trò chuyện với liên hệ này.">
        <textarea
          rows={5}
          className={ui.FIELD_CLASS}
          placeholder="Ví dụ: Nhắn gọn, thân mật, hay dùng 'dạ' đầu câu và kết thúc bằng emoji nhẹ..."
          value={personaSummary}
          disabled={busy}
          onChange={(event) => setPersonaSummary(event.target.value)}
        />
      </ui.Field>

      {persona && (
        <p className="text-label text-ink-soft">
          Số tin của chủ tài khoản: {persona.own_msg_count} · Tin đối phương: {persona.inbound_msg_count}
          {persona.updated_at ? ` · Cập nhật: ${formatTime(persona.updated_at)}` : ""}
        </p>
      )}
    </Sheet>
  );
}

function PolicyRow({
  policy,
  onSaved,
}: {
  policy: RolePolicy;
  onSaved: (next: RolePolicy) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [allowAgentMemory, setAllowAgentMemory] = useState(policy.allow_agent_memory);
  const [allowUserMemory, setAllowUserMemory] = useState(policy.allow_user_memory);
  const [allowKb, setAllowKb] = useState(policy.allow_kb);
  const [allowScenarios, setAllowScenarios] = useState(policy.allow_scenarios);
  const [kbPrefixes, setKbPrefixes] = useState(policy.kb_doc_prefixes.join(", "));
  const [autonomy, setAutonomy] = useState<PolicyAutonomy>(policy.autonomy);
  const [sensitiveKeywords, setSensitiveKeywords] = useState(policy.sensitive_keywords.join(", "));
  const [defaultPersona, setDefaultPersona] = useState(policy.default_persona);

  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    setAllowAgentMemory(policy.allow_agent_memory);
    setAllowUserMemory(policy.allow_user_memory);
    setAllowKb(policy.allow_kb);
    setAllowScenarios(policy.allow_scenarios);
    setKbPrefixes(policy.kb_doc_prefixes.join(", "));
    setAutonomy(policy.autonomy);
    setSensitiveKeywords(policy.sensitive_keywords.join(", "));
    setDefaultPersona(policy.default_persona);
  }, [policy]);

  async function save() {
    setSaving(true);
    setError("");
    setNotice("");
    try {
      const saved = await skills.savePolicy(policy.group_role, {
        allow_agent_memory: allowAgentMemory,
        allow_user_memory: allowUserMemory,
        allow_kb: allowKb,
        allow_scenarios: allowScenarios,
        kb_doc_prefixes: parseCsv(kbPrefixes),
        autonomy,
        sensitive_keywords: parseCsv(sensitiveKeywords),
        default_persona: defaultPersona.trim(),
      });
      onSaved(saved.policy);
      setNotice("Đã lưu chính sách.");
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setSaving(false);
    }
  }

  const title = policy.label.trim() || roleLabel(policy.group_role);
  const updated = formatTime(policy.updated_at);

  return (
    <li className="rounded-tile border border-line bg-surface p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-body font-bold text-heading">{title}</span>
            <ui.Badge>{policy.group_role}</ui.Badge>
            <ui.Badge tone="info">{AUTONOMY_LABEL[autonomy]}</ui.Badge>
          </div>
          <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-label text-ink-soft">
            <span>Bộ nhớ trợ lý: {allowAgentMemory ? "Bật" : "Tắt"}</span>
            <span>Bộ nhớ người dùng: {allowUserMemory ? "Bật" : "Tắt"}</span>
            <span>Kho tri thức (KB): {allowKb ? "Bật" : "Tắt"}</span>
            <span>Kịch bản: {allowScenarios ? "Bật" : "Tắt"}</span>
          </p>
        </div>
        <ui.Button variant="secondary" onClick={() => setExpanded((open) => !open)}>
          {expanded ? "Thu gọn" : "Chỉnh chính sách"}
        </ui.Button>
      </div>

      {expanded && (
        <div className="mt-4 space-y-4 border-t border-line pt-4">
          {error && <ui.Notice tone="danger">{error}</ui.Notice>}
          {notice && <ui.Notice tone="success">{notice}</ui.Notice>}

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <div className="flex items-center justify-between gap-3 rounded-tile border border-line bg-tile px-3 py-2">
              <span className="text-small text-ink">Bộ nhớ trợ lý (Agent memory)</span>
              <ui.Toggle
                checked={allowAgentMemory}
                onChange={setAllowAgentMemory}
                label="Cho phép bộ nhớ trợ lý"
                disabled={saving}
              />
            </div>

            <div className="flex items-center justify-between gap-3 rounded-tile border border-line bg-tile px-3 py-2">
              <span className="text-small text-ink">Bộ nhớ người dùng (User memory)</span>
              <ui.Toggle
                checked={allowUserMemory}
                onChange={setAllowUserMemory}
                label="Cho phép bộ nhớ người dùng"
                disabled={saving}
              />
            </div>

            <div className="flex items-center justify-between gap-3 rounded-tile border border-line bg-tile px-3 py-2">
              <span className="text-small text-ink">Kho tri thức (KB)</span>
              <ui.Toggle
                checked={allowKb}
                onChange={setAllowKb}
                label="Cho phép tra cứu Kho tri thức"
                disabled={saving}
              />
            </div>

            <div className="flex items-center justify-between gap-3 rounded-tile border border-line bg-tile px-3 py-2">
              <span className="text-small text-ink">Kịch bản hội thoại (Scenarios)</span>
              <ui.Toggle
                checked={allowScenarios}
                onChange={setAllowScenarios}
                label="Cho phép áp dụng kịch bản"
                disabled={saving}
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <ui.Field
              label="Tiền tố tài liệu KB được phép đọc"
              hint="Ngăn cách bằng dấu phẩy; để trống nếu cho phép toàn bộ KB."
            >
              <ui.Input
                placeholder="ví dụ: cong-khai/, bang-gia/"
                value={kbPrefixes}
                disabled={saving}
                onChange={(event) => setKbPrefixes(event.target.value)}
              />
            </ui.Field>

            <ui.Field label="Mức tự quyết khi trả lời">
              <ui.Select
                value={autonomy}
                options={POLICY_AUTONOMY_OPTIONS}
                disabled={saving}
                onChange={(event) => setAutonomy(asPolicyAutonomy(event.target.value))}
              />
            </ui.Field>
          </div>

          <ui.Field
            label="Từ khóa nhạy cảm (chuyển sang nháp chờ duyệt)"
            hint="Ngăn cách bằng dấu phẩy. Áp dụng khi mức tự quyết là giữ nháp với nội dung nhạy cảm."
          >
            <ui.Input
              placeholder="ví dụ: chuyển khoản, mật khẩu, hợp đồng, chiết khấu"
              value={sensitiveKeywords}
              disabled={saving}
              onChange={(event) => setSensitiveKeywords(event.target.value)}
            />
          </ui.Field>

          <ui.Field label="Giọng điệu mặc định của nhóm (default_persona)">
            <textarea
              rows={3}
              className={ui.FIELD_CLASS}
              placeholder="Mô tả phong cách trả lời mặc định khi liên hệ trong nhóm này chưa có bản thể riêng..."
              value={defaultPersona}
              disabled={saving}
              onChange={(event) => setDefaultPersona(event.target.value)}
            />
          </ui.Field>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-label text-ink-soft">{updated ? `Cập nhật: ${updated}` : ""}</span>
            <ui.Button busy={saving} onClick={() => void save()}>
              Lưu chính sách
            </ui.Button>
          </div>
        </div>
      )}
    </li>
  );
}

/** Trang quản lý Danh bạ Bản thể liên hệ và Chính sách Vách ngăn theo 6 nhóm quan hệ. */
export function PersonasPage({ choices }: { choices: Choices }) {
  const [personas, setPersonas] = useState<ContactPersona[] | null>(null);
  const [personaError, setPersonaError] = useState("");
  const [cloneNotice, setCloneNotice] = useState("");
  const [cloningAll, setCloningAll] = useState(false);

  const [q, setQ] = useState("");
  const [channelFilter, setChannelFilter] = useState("");
  const [roleFilter, setRoleFilter] = useState("");
  const [editing, setEditing] = useState<ContactPersona | "new" | null>(null);

  const [policies, setPolicies] = useState<RolePolicy[] | null>(null);
  const [policyError, setPolicyError] = useState("");

  const loadPersonas = useCallback(async () => {
    setPersonaError("");
    try {
      const response = await skills.personas({
        channel: channelFilter || undefined,
        group_role: roleFilter || undefined,
      });
      setPersonas(response.personas);
    } catch (err) {
      setPersonaError(messageOf(err));
      setPersonas([]);
    }
  }, [channelFilter, roleFilter]);

  const loadPolicies = useCallback(async () => {
    setPolicyError("");
    try {
      const response = await skills.policies();
      setPolicies(response.policies);
    } catch (err) {
      setPolicyError(messageOf(err));
      setPolicies([]);
    }
  }, []);

  useEffect(() => {
    void loadPersonas();
  }, [loadPersonas]);

  useEffect(() => {
    void loadPolicies();
  }, [loadPolicies]);

  async function cloneAll() {
    setCloningAll(true);
    setPersonaError("");
    setCloneNotice("");
    try {
      const result = await skills.clonePersona({});
      const countText = typeof result.cloned === "number" ? ` (${result.cloned} liên hệ được cập nhật)` : "";
      setCloneNotice(`Đã hoàn tất học giọng tự động${countText}.`);
      await loadPersonas();
    } catch (err) {
      setPersonaError(messageOf(err));
    } finally {
      setCloningAll(false);
    }
  }

  const channelFilterOptions = useMemo(() => {
    const names = new Set<string>(choices.channels);
    for (const item of personas ?? []) {
      if (item.channel) names.add(item.channel);
    }
    return [
      { value: "", label: "Mọi kênh" },
      ...Array.from(names)
        .sort()
        .map((name) => ({ value: name, label: name })),
    ];
  }, [choices.channels, personas]);

  const shownPersonas = useMemo(() => {
    const needle = foldSearch(q.trim());
    const list = personas ?? [];
    if (!needle) return list;
    return list.filter((item) =>
      foldSearch(
        `${item.display_name} ${item.peer_id} ${item.user_id} ${item.channel} ${item.self_pronoun} ${item.peer_pronoun} ${item.persona_summary} ${roleLabel(item.group_role)}`,
      ).includes(needle),
    );
  }, [personas, q]);

  return (
    <div className="space-y-6">
      <ui.PageHeader
        title="Đa bản thể & Vách ngăn"
        subtitle="Quản lý giọng điệu, xưng hô theo từng liên hệ và thiết lập vách ngăn bộ nhớ, mức tự quyết cho 6 nhóm quan hệ."
      />

      <ui.Card
        title="Danh bạ Bản thể theo từng liên hệ"
        aside={
          <div className="flex flex-wrap gap-2">
            <ui.Button variant="secondary" busy={cloningAll} onClick={() => void cloneAll()}>
              Học giọng tự động ngay
            </ui.Button>
            <ui.Button onClick={() => setEditing("new")}>Thêm / Ghép liên hệ</ui.Button>
          </div>
        }
      >
        <div className="space-y-4">
          <div className="flex flex-wrap gap-2">
            <div className="min-w-48 flex-1">
              <ui.Input
                aria-label="Tìm liên hệ theo tên, mã hoặc giọng điệu"
                placeholder="Tìm theo tên hiển thị, peer_id, xưng hô hoặc giọng điệu..."
                value={q}
                onChange={(event) => setQ(event.target.value)}
              />
            </div>
            <div className="w-full sm:w-44">
              <ui.Select
                aria-label="Lọc theo kênh"
                value={channelFilter}
                options={channelFilterOptions}
                onChange={(event) => setChannelFilter(event.target.value)}
              />
            </div>
            <div className="w-full sm:w-44">
              <ui.Select
                aria-label="Lọc theo vai trò"
                value={roleFilter}
                options={ROLE_FILTER_OPTIONS}
                onChange={(event) => setRoleFilter(event.target.value)}
              />
            </div>
          </div>

          {cloneNotice && <ui.Notice tone="success">{cloneNotice}</ui.Notice>}
          {personaError && (
            <ui.Notice tone="danger">
              <span className="flex flex-wrap items-center justify-between gap-2">
                {personaError}
                <ui.Button variant="secondary" onClick={() => void loadPersonas()}>
                  Thử lại
                </ui.Button>
              </span>
            </ui.Notice>
          )}

          {personas === null && <p className="py-6 text-center text-small text-ink-soft">Đang tải danh bạ bản thể…</p>}
          {personas !== null && personas.length === 0 && !personaError && (
            <ui.Empty>Chưa có bản thể liên hệ nào. Bấm "Thêm / Ghép liên hệ" hoặc "Học giọng tự động ngay".</ui.Empty>
          )}
          {personas !== null && personas.length > 0 && shownPersonas.length === 0 && (
            <ui.Empty>Không có liên hệ nào khớp bộ lọc tìm kiếm.</ui.Empty>
          )}

          {shownPersonas.length > 0 && (
            <ul className="space-y-2">
              {shownPersonas.map((item) => (
                <PersonaRow
                  key={`${item.channel}:${item.peer_id}`}
                  persona={item}
                  onEdit={() => setEditing(item)}
                />
              ))}
            </ul>
          )}
        </div>
      </ui.Card>

      <ui.Card title="Chính sách Vách ngăn Memory & Tự quyết theo 6 Nhóm quan hệ">
        <div className="space-y-3">
          <p className="text-small text-ink-soft">
            Mỗi nhóm quan hệ quy định phạm vi bộ nhớ được đọc, tiền tố tài liệu KB, từ khóa nhạy cảm và mức tự động gửi tin.
            Chính sách mẫu chưa có hiệu lực: nó chỉ áp dụng khi bạn sửa khác bản mẫu, hoặc cho liên hệ bạn đã tự cấu hình.
          </p>

          {policyError && (
            <ui.Notice tone="danger">
              <span className="flex flex-wrap items-center justify-between gap-2">
                {policyError}
                <ui.Button variant="secondary" onClick={() => void loadPolicies()}>
                  Thử lại
                </ui.Button>
              </span>
            </ui.Notice>
          )}

          {policies === null && <p className="py-6 text-center text-small text-ink-soft">Đang tải chính sách nhóm…</p>}
          {policies !== null && policies.length === 0 && !policyError && (
            <ui.Empty>Chưa có chính sách nhóm quan hệ nào.</ui.Empty>
          )}

          {policies !== null && policies.length > 0 && (
            <ul className="space-y-2">
              {policies.map((policy) => (
                <PolicyRow
                  key={policy.group_role}
                  policy={policy}
                  onSaved={(saved) =>
                    setPolicies((current) =>
                      current ? current.map((entry) => (entry.group_role === saved.group_role ? saved : entry)) : [saved],
                    )
                  }
                />
              ))}
            </ul>
          )}
        </div>
      </ui.Card>

      {editing !== null && (
        <PersonaSheet
          key={editing === "new" ? "new" : `${editing.channel}:${editing.peer_id}`}
          persona={editing === "new" ? null : editing}
          choices={choices}
          onClose={() => setEditing(null)}
          onChanged={() => void loadPersonas()}
        />
      )}
    </div>
  );
}
