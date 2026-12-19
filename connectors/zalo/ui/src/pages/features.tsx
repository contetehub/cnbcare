/** Extended Zalo personal features: quick tools and full 142-action zca-js API explorer. */
import { useCallback, useEffect, useMemo, useState } from "react";

import { messageOf, zalo } from "../client";
import { AccountPicker, Section, Switch, useAccounts } from "../parts";
import { ui, type KitTone } from "../sdk";
import type {
  Group,
  ZcaActionCatalogResponse,
  ZcaActionCategory,
  ZcaActionKind,
  ZcaActionRunResponse,
  ZcaActionSpec,
} from "../types";

const CATEGORY_ORDER: readonly ZcaActionCategory[] = [
  "messaging",
  "reminders_notes_polls",
  "friends_contacts",
  "groups",
  "conversations_labels",
  "business_autoreply",
  "profile_settings",
  "stickers",
];

const CATEGORY_LABEL: Record<ZcaActionCategory, string> = {
  messaging: "Nhắn tin & Tương tác",
  reminders_notes_polls: "Nhắc hẹn, Ghi chú & Bình chọn",
  friends_contacts: "Bạn bè & Danh bạ",
  groups: "Quản trị Nhóm",
  conversations_labels: "Hội thoại & Phân loại nhãn",
  business_autoreply: "ZBusiness & Tự động trả lời",
  profile_settings: "Hồ sơ & Cài đặt nick",
  stickers: "Nhãn dán (Stickers)",
};

const KIND_LABEL: Record<ZcaActionKind, string> = {
  read: "Đọc (read)",
  write: "Ghi (write)",
  send: "Gửi tin (send)",
};

const KIND_TONE: Record<ZcaActionKind, KitTone> = {
  read: "info",
  write: "warning",
  send: "danger",
};

type GroupTaskAction = "createReminder" | "createNote" | "createPoll";

const GROUP_TASK_OPTIONS: readonly { value: GroupTaskAction; label: string }[] = [
  { value: "createReminder", label: "Tạo nhắc hẹn (createReminder)" },
  { value: "createNote", label: "Tạo ghi chú ghim (createNote)" },
  { value: "createPoll", label: "Tạo bình chọn nhóm (createPoll)" },
];

const REMINDER_REPEAT_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "0", label: "Không lặp" },
  { value: "1", label: "Hằng ngày" },
  { value: "2", label: "Hằng tuần" },
  { value: "3", label: "Hằng tháng" },
];

function formatJson(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function parsePollOptions(raw: string): string[] {
  return raw
    .split(/[\r\n,]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

interface ActionResultBoxProps {
  result: ZcaActionRunResponse | null;
  error: string;
  onClear: () => void;
}

function ActionResultBox({ result, error, onClear }: ActionResultBoxProps) {
  if (!error && !result) return null;
  return (
    <div className="mt-4 space-y-2">
      {error && <ui.Notice tone="danger">{error}</ui.Notice>}
      {result && (
        <div className="rounded-tile border border-line bg-tile p-3">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <span className="flex flex-wrap items-center gap-2">
              <ui.Badge tone="success">Thành công</ui.Badge>
              <span className="font-mono text-label text-ink">{result.action}</span>
              {result.kind && <ui.Badge tone={KIND_TONE[result.kind]}>{result.kind}</ui.Badge>}
              {result.category && <ui.Badge>{CATEGORY_LABEL[result.category]}</ui.Badge>}
            </span>
            <ui.Button type="button" variant="ghost" onClick={onClear}>
              Xóa kết quả
            </ui.Button>
          </div>
          <pre className="max-h-72 overflow-auto rounded-tile border border-line bg-surface p-3 font-mono text-label whitespace-pre-wrap break-words text-ink">
            {formatJson(result.data)}
          </pre>
        </div>
      )}
    </div>
  );
}

export function FeaturesPage() {
  const { accounts, error: accountsError } = useAccounts();
  const personal = useMemo(() => (accounts ?? []).filter((a) => a.channel === "zalo_personal"), [accounts]);
  const [pickedAccountId, setPickedAccountId] = useState("");
  const accountId = personal.some((a) => a.id === pickedAccountId) ? pickedAccountId : (personal[0]?.id ?? "");
  const selectedAccount = personal.find((a) => a.id === accountId);

  const [catalog, setCatalog] = useState<ZcaActionCatalogResponse | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState("");
  const [groups, setGroups] = useState<Group[]>([]);
  const [groupsError, setGroupsError] = useState("");

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      const next = await zalo.actionCatalog();
      setCatalog(next);
      setCatalogError("");
    } catch (err) {
      setCatalogError(messageOf(err));
    } finally {
      setCatalogLoading(false);
    }
  }, []);

  const loadGroups = useCallback(async (targetAccountId: string) => {
    if (!targetAccountId) {
      setGroups([]);
      setGroupsError("");
      return;
    }
    try {
      const found = await zalo.groups(targetAccountId);
      setGroups(found);
      setGroupsError("");
    } catch (err) {
      setGroups([]);
      setGroupsError(messageOf(err));
    }
  }, []);

  useEffect(() => {
    void loadCatalog();
  }, [loadCatalog]);

  useEffect(() => {
    void loadGroups(accountId);
  }, [accountId, loadGroups]);

  const runningAccounts = catalog?.running_accounts ?? [];
  const runningInfo = runningAccounts.find((item) => item.account_id === accountId);
  const isAccountRunning = Boolean(runningInfo || selectedAccount?.running);
  const canExecute = Boolean(accountId && isAccountRunning);

  // Card 1: Phone lookup & Profile quick actions
  const [phoneInput, setPhoneInput] = useState("");
  const [profileBusyAction, setProfileBusyAction] = useState<string | null>(null);
  const [profileResult, setProfileResult] = useState<ZcaActionRunResponse | null>(null);
  const [profileError, setProfileError] = useState("");

  async function runProfileAction(action: string, args: unknown[]) {
    if (!accountId) {
      setProfileError("Vui lòng chọn nick cá nhân đang chạy.");
      return;
    }
    setProfileBusyAction(action);
    setProfileError("");
    try {
      const res = await zalo.runAction(accountId, { action, args });
      setProfileResult(res);
    } catch (err) {
      setProfileResult(null);
      setProfileError(messageOf(err));
    } finally {
      setProfileBusyAction(null);
    }
  }

  function handleFindPhone() {
    const trimmed = phoneInput.trim();
    if (!trimmed) {
      setProfileError("Nhập số điện thoại cần tra cứu.");
      return;
    }
    void runProfileAction("findUser", [trimmed]);
  }

  // Card 2: Group reminders, pinned notes & polls
  const [pickedGroupId, setPickedGroupId] = useState("");
  const [manualGroupId, setManualGroupId] = useState("");
  const effectiveGroupId =
    groups.length > 0
      ? groups.some((g) => g.thread_id === pickedGroupId)
        ? pickedGroupId
        : (groups[0]?.thread_id ?? "")
      : manualGroupId.trim();

  const [groupTask, setGroupTask] = useState<GroupTaskAction>("createReminder");
  const [taskTitle, setTaskTitle] = useState("");
  const [reminderTime, setReminderTime] = useState("");
  const [reminderRepeat, setReminderRepeat] = useState("0");
  const [notePin, setNotePin] = useState(true);
  const [pollOptionsText, setPollOptionsText] = useState("");
  const [pollMultiChoice, setPollMultiChoice] = useState(false);
  const [groupBusy, setGroupBusy] = useState(false);
  const [groupResult, setGroupResult] = useState<ZcaActionRunResponse | null>(null);
  const [groupError, setGroupError] = useState("");

  async function handleCreateGroupTask() {
    if (!accountId) {
      setGroupError("Vui lòng chọn nick cá nhân đang chạy.");
      return;
    }
    if (!effectiveGroupId) {
      setGroupError("Chọn một nhóm Zalo hoặc nhập mã nhóm (thread_id).");
      return;
    }
    const title = taskTitle.trim();
    if (!title) {
      setGroupError(groupTask === "createPoll" ? "Nhập câu hỏi bình chọn." : "Nhập tiêu đề hoặc nội dung.");
      return;
    }

    let args: unknown[];
    if (groupTask === "createReminder") {
      const payload: Record<string, unknown> = {
        title,
        repeat: Number(reminderRepeat) || 0,
      };
      if (reminderTime.trim()) {
        const ms = Date.parse(reminderTime);
        if (Number.isNaN(ms)) {
          setGroupError("Thời điểm nhắc hẹn không hợp lệ.");
          return;
        }
        payload.startTime = ms;
      }
      args = [payload, effectiveGroupId, 1];
    } else if (groupTask === "createNote") {
      args = [{ title, pinAct: notePin }, effectiveGroupId];
    } else {
      const options = parsePollOptions(pollOptionsText);
      if (options.length < 2) {
        setGroupError("Bình chọn cần ít nhất 2 lựa chọn (ngăn cách bằng dấu phẩy hoặc xuống dòng).");
        return;
      }
      args = [{ question: title, options, allowMultiChoices: pollMultiChoice }, effectiveGroupId];
    }

    setGroupBusy(true);
    setGroupError("");
    try {
      const res = await zalo.runAction(accountId, { action: groupTask, args, proactive: false });
      setGroupResult(res);
    } catch (err) {
      setGroupResult(null);
      setGroupError(messageOf(err));
    } finally {
      setGroupBusy(false);
    }
  }

  // Card 3: ZBusiness — Quick messages & Auto-reply
  const [bizTargetUid, setBizTargetUid] = useState("");
  const [quickKeyword, setQuickKeyword] = useState("");
  const [quickTitle, setQuickTitle] = useState("");
  const [bizBusyAction, setBizBusyAction] = useState<string | null>(null);
  const [bizResult, setBizResult] = useState<ZcaActionRunResponse | null>(null);
  const [bizError, setBizError] = useState("");

  async function runBizAction(action: string, args: unknown[]) {
    if (!accountId) {
      setBizError("Vui lòng chọn nick cá nhân đang chạy.");
      return;
    }
    setBizBusyAction(action);
    setBizError("");
    try {
      const res = await zalo.runAction(accountId, { action, args });
      setBizResult(res);
    } catch (err) {
      setBizResult(null);
      setBizError(messageOf(err));
    } finally {
      setBizBusyAction(null);
    }
  }

  function handleGetBizAccount() {
    const uid = bizTargetUid.trim() || runningInfo?.own_id || "";
    if (!uid) {
      setBizError("Nhập UID cần kiểm tra (hoặc bật nick để tự lấy own_id).");
      return;
    }
    void runBizAction("getBizAccount", [uid]);
  }

  function handleAddQuickMessage() {
    const keyword = quickKeyword.trim();
    const title = quickTitle.trim();
    if (!keyword || !title) {
      setBizError("Nhập đầy đủ phím tắt từ khóa và nội dung tin nhắn nhanh.");
      return;
    }
    void runBizAction("addQuickMessage", [{ keyword, title }]);
  }

  // Card 4: Full 142 API Explorer
  const [explorerCategory, setExplorerCategory] = useState<ZcaActionCategory | "all">("all");
  const [explorerKind, setExplorerKind] = useState<ZcaActionKind | "all">("all");
  const [explorerSearch, setExplorerSearch] = useState("");
  const [selectedActionName, setSelectedActionName] = useState("");
  const [argsJsonText, setArgsJsonText] = useState("[]");
  const [proactive, setProactive] = useState(false);
  const [explorerBusy, setExplorerBusy] = useState(false);
  const [explorerResult, setExplorerResult] = useState<ZcaActionRunResponse | null>(null);
  const [explorerError, setExplorerError] = useState("");

  const allActions = catalog?.actions ?? [];

  const categoryCounts = useMemo(() => {
    const counts = new Map<ZcaActionCategory, number>();
    for (const item of allActions) {
      counts.set(item.category, (counts.get(item.category) ?? 0) + 1);
    }
    return counts;
  }, [allActions]);

  const filteredActions = useMemo(() => {
    const q = explorerSearch.trim().toLocaleLowerCase();
    return allActions.filter((spec) => {
      if (explorerCategory !== "all" && spec.category !== explorerCategory) return false;
      if (explorerKind !== "all" && spec.kind !== explorerKind) return false;
      if (!q) return true;
      return (
        spec.action.toLocaleLowerCase().includes(q) ||
        spec.summary.toLocaleLowerCase().includes(q) ||
        spec.args_hint.toLocaleLowerCase().includes(q)
      );
    });
  }, [allActions, explorerCategory, explorerKind, explorerSearch]);

  const selectedSpec: ZcaActionSpec | undefined = useMemo(() => {
    if (selectedActionName) {
      const exact = allActions.find((item) => item.action === selectedActionName);
      if (exact) return exact;
    }
    return filteredActions[0] ?? allActions[0];
  }, [allActions, filteredActions, selectedActionName]);

  useEffect(() => {
    if (!selectedActionName && selectedSpec) {
      setSelectedActionName(selectedSpec.action);
      setArgsJsonText(JSON.stringify(selectedSpec.sample_args, null, 2));
    }
  }, [selectedActionName, selectedSpec]);

  function handleSelectAction(spec: ZcaActionSpec) {
    setSelectedActionName(spec.action);
    setArgsJsonText(JSON.stringify(spec.sample_args, null, 2));
    setExplorerError("");
    setExplorerResult(null);
  }

  async function handleRunExplorer() {
    if (!accountId) {
      setExplorerError("Vui lòng chọn nick cá nhân đang chạy.");
      return;
    }
    if (!selectedSpec) {
      setExplorerError("Chưa chọn API để chạy.");
      return;
    }
    let parsedArgs: unknown;
    try {
      const raw = argsJsonText.trim();
      parsedArgs = raw === "" ? [] : JSON.parse(raw);
    } catch (err) {
      setExplorerError(`JSON tham số không hợp lệ: ${messageOf(err)}`);
      return;
    }
    if (!Array.isArray(parsedArgs)) {
      setExplorerError("Tham số args phải là một mảng JSON (ví dụ: [] hoặc [\"0901234567\"]).");
      return;
    }
    setExplorerBusy(true);
    setExplorerError("");
    try {
      const res = await zalo.runAction(accountId, {
        action: selectedSpec.action,
        args: parsedArgs,
        proactive,
      });
      setExplorerResult(res);
    } catch (err) {
      setExplorerResult(null);
      setExplorerError(messageOf(err));
    } finally {
      setExplorerBusy(false);
    }
  }

  const categoryOptions = useMemo(() => {
    const categories = catalog?.categories.length ? catalog.categories : CATEGORY_ORDER;
    return [
      { value: "all", label: `Tất cả danh mục (${allActions.length})` },
      ...categories.map((cat) => ({
        value: cat,
        label: `${CATEGORY_LABEL[cat]} (${categoryCounts.get(cat) ?? 0})`,
      })),
    ];
  }, [allActions.length, catalog?.categories, categoryCounts]);

  const kindOptions: readonly { value: string; label: string }[] = [
    { value: "all", label: "Mọi loại tác vụ" },
    { value: "read", label: KIND_LABEL.read },
    { value: "write", label: KIND_LABEL.write },
    { value: "send", label: KIND_LABEL.send },
  ];

  const groupSelectOptions = useMemo(
    () =>
      groups.map((g) => ({
        value: g.thread_id,
        label: `${g.name || "(không tên)"} (${g.thread_id})`,
      })),
    [groups],
  );

  const totalApiCount = catalog?.total ?? 142;
  const totalCategoryCount = catalog?.categories.length ?? 8;

  return (
    <div className="space-y-6">
      <ui.PageHeader
        title="Tính năng mở rộng"
        subtitle="Gọi trực tiếp toàn bộ 142 API zca-js cho nick Zalo cá nhân: tra cứu SĐT, nhắc hẹn/ghi chú/bình chọn nhóm, ZBusiness và trình khám phá API."
        aside={
          <ui.Button
            type="button"
            variant="secondary"
            busy={catalogLoading}
            onClick={() => {
              void loadCatalog();
              void loadGroups(accountId);
            }}
          >
            Làm mới
          </ui.Button>
        }
      />

      <div className="flex flex-wrap items-center gap-2">
        <ui.Badge tone="info">{totalApiCount} API</ui.Badge>
        <ui.Badge>{totalCategoryCount} danh mục</ui.Badge>
        <ui.Badge tone={runningAccounts.length > 0 ? "success" : "warning"}>
          {runningAccounts.length} nick đang chạy
        </ui.Badge>
        {runningInfo?.own_id && <ui.Badge>UID: {runningInfo.own_id}</ui.Badge>}
      </div>

      {(accountsError || catalogError || groupsError) && (
        <ui.Notice tone="danger">{accountsError || catalogError || groupsError}</ui.Notice>
      )}

      {accounts !== null && personal.length === 0 && (
        <ui.Empty>
          Chưa có nick cá nhân (zalo_personal) nào. Tính năng mở rộng zca-js chỉ hỗ trợ nick cá nhân đã đăng nhập QR.
        </ui.Empty>
      )}

      {personal.length > 0 && (
        <div className="space-y-3">
          <div className="sm:max-w-sm">
            <AccountPicker accounts={personal} value={accountId} onChange={setPickedAccountId} />
          </div>
          {!isAccountRunning && (
            <ui.Notice tone="warning">
              Nick cá nhân đang chọn chưa ở trạng thái chạy. Hãy mở tab "Tài khoản Zalo", bật nick và đăng nhập QR trước
              khi thực thi API.
            </ui.Notice>
          )}
        </div>
      )}

      {/* Card 1: Phone lookup & Profile */}
      <ui.Card
        title="1. Tra cứu SĐT & Hồ sơ nick"
        aside={<ui.Badge tone="info">findUser · hồ sơ</ui.Badge>}
      >
        <div className="grid gap-4 lg:grid-cols-2">
          <Section title="Tra cứu người dùng theo SĐT (findUser)">
            <ui.Field label="Số điện thoại" hint="Ví dụ: 0901234567 hoặc 84901234567">
              <div className="flex flex-col gap-2 sm:flex-row">
                <div className="min-w-0 flex-1">
                  <ui.Input
                    type="tel"
                    placeholder="Nhập số điện thoại..."
                    value={phoneInput}
                    onChange={(e) => setPhoneInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        handleFindPhone();
                      }
                    }}
                  />
                </div>
                <ui.Button
                  type="button"
                  busy={profileBusyAction === "findUser"}
                  disabled={!canExecute}
                  onClick={handleFindPhone}
                >
                  Tra cứu SĐT
                </ui.Button>
              </div>
            </ui.Field>
          </Section>

          <Section title="Xem nhanh hồ sơ, nhãn & cài đặt nick">
            <p className="text-label text-ink-soft">
              Kiểm tra nhanh thông tin nick đang đăng nhập, bộ nhãn phân loại hội thoại và cài đặt quyền riêng tư.
            </p>
            <div className="flex flex-wrap gap-2">
              <ui.Button
                type="button"
                variant="secondary"
                busy={profileBusyAction === "fetchAccountInfo"}
                disabled={!canExecute}
                onClick={() => void runProfileAction("fetchAccountInfo", [])}
              >
                fetchAccountInfo
              </ui.Button>
              <ui.Button
                type="button"
                variant="secondary"
                busy={profileBusyAction === "getLabels"}
                disabled={!canExecute}
                onClick={() => void runProfileAction("getLabels", [])}
              >
                getLabels
              </ui.Button>
              <ui.Button
                type="button"
                variant="secondary"
                busy={profileBusyAction === "getSettings"}
                disabled={!canExecute}
                onClick={() => void runProfileAction("getSettings", [])}
              >
                getSettings
              </ui.Button>
            </div>
          </Section>
        </div>

        <ActionResultBox
          result={profileResult}
          error={profileError}
          onClear={() => {
            setProfileResult(null);
            setProfileError("");
          }}
        />
      </ui.Card>

      {/* Card 2: Group reminders, notes & polls */}
      <ui.Card
        title="2. Nhắc hẹn, Ghi chú ghim & Bình chọn nhóm"
        aside={<ui.Badge tone="warning">reminders_notes_polls</ui.Badge>}
      >
        <div className="space-y-4">
          <div className="grid gap-4 sm:grid-cols-2">
            {groups.length > 0 ? (
              <ui.Field
                label="Nhóm Zalo mục tiêu"
                hint={`Đang có ${groups.length} nhóm đã đồng bộ cho nick này.`}
              >
                <ui.Select
                  aria-label="Nhóm Zalo mục tiêu"
                  value={effectiveGroupId}
                  onChange={(e) => setPickedGroupId(e.target.value)}
                  options={groupSelectOptions}
                />
              </ui.Field>
            ) : (
              <ui.Field
                label="Mã nhóm Zalo (thread_id)"
                hint='Chưa có nhóm đồng bộ cho nick này. Nhập trực tiếp thread_id hoặc vào tab "Nhóm Zalo" bấm đồng bộ.'
              >
                <ui.Input
                  placeholder="Nhập mã nhóm (groupId / thread_id)..."
                  value={manualGroupId}
                  onChange={(e) => setManualGroupId(e.target.value)}
                />
              </ui.Field>
            )}

            <ui.Field label="Loại tác vụ">
              <ui.Select
                aria-label="Loại tác vụ nhóm"
                value={groupTask}
                onChange={(e) => {
                  setGroupTask(e.target.value as GroupTaskAction);
                  setGroupError("");
                }}
                options={GROUP_TASK_OPTIONS}
              />
            </ui.Field>
          </div>

          <ui.Field
            label={
              groupTask === "createPoll"
                ? "Câu hỏi bình chọn"
                : groupTask === "createNote"
                  ? "Nội dung ghi chú"
                  : "Tiêu đề nhắc hẹn"
            }
          >
            {groupTask === "createNote" ? (
              <textarea
                className={ui.FIELD_CLASS}
                rows={3}
                placeholder="VD: Lịch trực phòng khám tuần này..."
                value={taskTitle}
                onChange={(e) => setTaskTitle(e.target.value)}
              />
            ) : (
              <ui.Input
                placeholder={
                  groupTask === "createPoll" ? "VD: Chọn khung giờ họp giao ban?" : "VD: Họp giao ban đầu tuần"
                }
                value={taskTitle}
                onChange={(e) => setTaskTitle(e.target.value)}
              />
            )}
          </ui.Field>

          {groupTask === "createReminder" && (
            <div className="grid gap-4 sm:grid-cols-2">
              <ui.Field label="Thời điểm nhắc (tùy chọn)" hint="Để trống nếu muốn dùng thời điểm mặc định từ Zalo.">
                <ui.Input
                  type="datetime-local"
                  value={reminderTime}
                  onChange={(e) => setReminderTime(e.target.value)}
                />
              </ui.Field>
              <ui.Field label="Chế độ lặp lại">
                <ui.Select
                  aria-label="Chế độ lặp lại nhắc hẹn"
                  value={reminderRepeat}
                  onChange={(e) => setReminderRepeat(e.target.value)}
                  options={REMINDER_REPEAT_OPTIONS}
                />
              </ui.Field>
            </div>
          )}

          {groupTask === "createNote" && (
            <Switch
              label="Ghim ghi chú lên bảng tin nhóm (pinAct)"
              hint="Hiển thị nổi bật ở đầu khung trò chuyện nhóm."
              checked={notePin}
              onChange={setNotePin}
            />
          )}

          {groupTask === "createPoll" && (
            <div className="space-y-3">
              <ui.Field
                label="Các phương án lựa chọn"
                hint="Nhập ít nhất 2 lựa chọn, ngăn cách bằng dấu phẩy hoặc xuống dòng."
              >
                <textarea
                  className={ui.FIELD_CLASS}
                  rows={4}
                  placeholder={"08:30 sáng\n14:00 chiều\n17:30 cuối ngày"}
                  value={pollOptionsText}
                  onChange={(e) => setPollOptionsText(e.target.value)}
                />
              </ui.Field>
              <Switch
                label="Cho phép chọn nhiều phương án"
                hint="Thành viên trong nhóm có thể bình chọn nhiều hơn một lựa chọn."
                checked={pollMultiChoice}
                onChange={setPollMultiChoice}
              />
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <ui.Button
              type="button"
              busy={groupBusy}
              disabled={!canExecute}
              onClick={() => void handleCreateGroupTask()}
            >
              Tạo ngay
            </ui.Button>
          </div>
        </div>

        <ActionResultBox
          result={groupResult}
          error={groupError}
          onClear={() => {
            setGroupResult(null);
            setGroupError("");
          }}
        />
      </ui.Card>

      {/* Card 3: ZBusiness — Quick messages & Auto-reply */}
      <ui.Card
        title="3. ZBusiness — Tin nhắn nhanh & Auto-reply"
        aside={<ui.Badge tone="info">business_autoreply</ui.Badge>}
      >
        <div className="grid gap-4 lg:grid-cols-2">
          <Section title="Tải danh sách ZBusiness">
            <ui.Field
              label="UID dùng cho getBizAccount (tùy chọn)"
              hint={
                runningInfo?.own_id
                  ? `Để trống sẽ tự dùng UID của nick hiện tại (${runningInfo.own_id}).`
                  : "Nhập userId cần tra cứu thông tin Zalo Business."
              }
            >
              <ui.Input
                placeholder={runningInfo?.own_id ?? "Nhập userId..."}
                value={bizTargetUid}
                onChange={(e) => setBizTargetUid(e.target.value)}
              />
            </ui.Field>
            <div className="flex flex-wrap gap-2">
              <ui.Button
                type="button"
                variant="secondary"
                busy={bizBusyAction === "getQuickMessageList"}
                disabled={!canExecute}
                onClick={() => void runBizAction("getQuickMessageList", [])}
              >
                getQuickMessageList
              </ui.Button>
              <ui.Button
                type="button"
                variant="secondary"
                busy={bizBusyAction === "getAutoReplyList"}
                disabled={!canExecute}
                onClick={() => void runBizAction("getAutoReplyList", [])}
              >
                getAutoReplyList
              </ui.Button>
              <ui.Button
                type="button"
                variant="secondary"
                busy={bizBusyAction === "getCatalogList"}
                disabled={!canExecute}
                onClick={() => void runBizAction("getCatalogList", [{ limit: 20, page: 0 }])}
              >
                getCatalogList
              </ui.Button>
              <ui.Button
                type="button"
                variant="secondary"
                busy={bizBusyAction === "getBizAccount"}
                disabled={!canExecute}
                onClick={handleGetBizAccount}
              >
                getBizAccount
              </ui.Button>
            </div>
          </Section>

          <Section title="Tạo nhanh Tin nhắn nhanh (addQuickMessage)">
            <ui.Field label="Phím tắt từ khóa (keyword)" hint="Ví dụ: /gio, /diachi, /banggia">
              <ui.Input
                placeholder="VD: /gio"
                value={quickKeyword}
                onChange={(e) => setQuickKeyword(e.target.value)}
              />
            </ui.Field>
            <ui.Field label="Nội dung mẫu (title)">
              <textarea
                className={ui.FIELD_CLASS}
                rows={3}
                placeholder="VD: Giờ làm việc từ 08:00 - 20:00 tất cả các ngày trong tuần."
                value={quickTitle}
                onChange={(e) => setQuickTitle(e.target.value)}
              />
            </ui.Field>
            <ui.Button
              type="button"
              busy={bizBusyAction === "addQuickMessage"}
              disabled={!canExecute}
              onClick={handleAddQuickMessage}
            >
              Tạo tin nhắn nhanh
            </ui.Button>
          </Section>
        </div>

        <ActionResultBox
          result={bizResult}
          error={bizError}
          onClear={() => {
            setBizResult(null);
            setBizError("");
          }}
        />
      </ui.Card>

      {/* Card 4: Full 142 API Explorer */}
      <ui.Card
        title={`4. Trình chạy toàn bộ ${totalApiCount} API zca-js (API Explorer)`}
        aside={
          <ui.Badge tone="info">
            Hiển thị {filteredActions.length}/{allActions.length}
          </ui.Badge>
        }
      >
        <div className="mb-4 grid gap-3 sm:grid-cols-[1fr_15rem_11rem]">
          <ui.Input
            type="search"
            aria-label="Tìm API zca-js"
            placeholder="Tìm theo tên API, mô tả hoặc tham số..."
            value={explorerSearch}
            onChange={(e) => setExplorerSearch(e.target.value)}
          />
          <ui.Select
            aria-label="Lọc danh mục API"
            value={explorerCategory}
            onChange={(e) => setExplorerCategory(e.target.value as ZcaActionCategory | "all")}
            options={categoryOptions}
          />
          <ui.Select
            aria-label="Lọc loại tác vụ API"
            value={explorerKind}
            onChange={(e) => setExplorerKind(e.target.value as ZcaActionKind | "all")}
            options={kindOptions}
          />
        </div>

        {allActions.length === 0 ? (
          <ui.Empty>
            {catalogLoading ? "Đang tải danh mục 142 API..." : "Chưa tải được danh mục API từ cầu nối."}
          </ui.Empty>
        ) : (
          <div className="grid gap-4 lg:grid-cols-[minmax(0,20rem)_minmax(0,1fr)]">
            <div className="max-h-[34rem] overflow-y-auto rounded-tile border border-line bg-surface">
              {filteredActions.length === 0 ? (
                <div className="p-4">
                  <ui.Empty>Không có API nào khớp bộ lọc hiện tại.</ui.Empty>
                </div>
              ) : (
                <ul className="divide-y divide-line">
                  {filteredActions.map((spec) => {
                    const active = selectedSpec?.action === spec.action;
                    return (
                      <li key={spec.action}>
                        <button
                          type="button"
                          onClick={() => handleSelectAction(spec)}
                          className={`flex w-full flex-col gap-1 px-3 py-2.5 text-left transition-colors ${
                            active ? "bg-tile" : "hover:bg-tile/60"
                          }`}
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="font-mono text-small font-medium break-all text-ink">{spec.action}</span>
                            <ui.Badge tone={KIND_TONE[spec.kind]}>{spec.kind}</ui.Badge>
                          </div>
                          <span className="line-clamp-2 text-label text-ink-soft">{spec.summary}</span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>

            <div className="min-w-0">
              {selectedSpec ? (
                <Section title="Chi tiết & thực thi API">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-small font-medium text-ink">{selectedSpec.action}</span>
                    <ui.Badge tone={KIND_TONE[selectedSpec.kind]}>{KIND_LABEL[selectedSpec.kind]}</ui.Badge>
                    <ui.Badge>{CATEGORY_LABEL[selectedSpec.category]}</ui.Badge>
                  </div>
                  <p className="text-small text-ink">{selectedSpec.summary}</p>
                  <div className="rounded-tile border border-line bg-tile px-3 py-2 font-mono text-label break-words text-ink-soft">
                    {selectedSpec.action}
                    {selectedSpec.args_hint}
                  </div>

                  <ui.Field
                    label="Tham số JSON (args)"
                    hint="Nhập mảng JSON tương ứng với thứ tự tham số trong chữ ký API phía trên."
                  >
                    <textarea
                      className={ui.FIELD_CLASS}
                      rows={6}
                      spellCheck={false}
                      value={argsJsonText}
                      onChange={(e) => setArgsJsonText(e.target.value)}
                    />
                  </ui.Field>

                  <Switch
                    label="Chế độ chủ động (proactive)"
                    hint="Chỉ ảnh hưởng các API loại send khi đi qua KillSwitch và giới hạn an toàn của tài khoản."
                    checked={proactive}
                    onChange={setProactive}
                  />

                  <div className="flex flex-wrap items-center gap-2">
                    <ui.Button
                      type="button"
                      busy={explorerBusy}
                      disabled={!canExecute}
                      onClick={() => void handleRunExplorer()}
                    >
                      Chạy API
                    </ui.Button>
                    <ui.Button
                      type="button"
                      variant="secondary"
                      onClick={() => {
                        setArgsJsonText(JSON.stringify(selectedSpec.sample_args, null, 2));
                        setExplorerError("");
                      }}
                    >
                      Khôi phục mẫu args
                    </ui.Button>
                  </div>

                  <ActionResultBox
                    result={explorerResult}
                    error={explorerError}
                    onClear={() => {
                      setExplorerResult(null);
                      setExplorerError("");
                    }}
                  />
                </Section>
              ) : (
                <ui.Empty>Chọn một API ở danh sách bên trái để xem hướng dẫn và chạy thử.</ui.Empty>
              )}
            </div>
          </div>
        )}
      </ui.Card>
    </div>
  );
}
