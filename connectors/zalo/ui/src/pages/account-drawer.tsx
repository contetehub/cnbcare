/** Create or change an account: its kind (at creation only), credentials, who it answers and how it behaves. */
import { useEffect, useMemo, useState } from "react";

import { agentTools, messageOf, zalo } from "../client";
import { GroupMatrixPicker } from "../group-matrix-picker";
import {
  type AccountForm,
  CHANNEL_HINT,
  CHANNEL_LABEL,
  EMPTY_OA_KEYS,
  PERSONAL_RISK,
  clampDelay,
  formOf,
  formProblem,
  groupItems,
  isFormDirty,
  oaKeysState,
  patchOf,
  personItems,
  withChannel,
} from "../logic";
import { Drawer, Section, Switch } from "../parts";
import { ui } from "../sdk";
import { PeopleAllowlistPicker, ToolAccessPicker } from "../smart-picker";
import type { Account, ChannelKind, Contact, Friend, Group, OaKeys, ReactionIcon } from "../types";

/** The people a form lists: the most recent ones who wrote to the account (the Danh bạ page pages through all). */
const PEOPLE_SHOWN = 200;

const CHANNELS: readonly ChannelKind[] = ["zalo_personal", "zalo_bot", "zalo_oa"];

const OA_FIELDS: readonly { key: keyof OaKeys; label: string }[] = [
  { key: "app_id", label: "App ID" },
  { key: "app_secret", label: "App secret" },
  { key: "oa_secret_key", label: "OA secret key (kiểm chữ ký webhook)" },
  { key: "refresh_token", label: "Refresh token (OAuth v4)" },
];

type DrawerTab = "general" | "people" | "groups" | "tools";

export function AccountDrawer({
  account,
  onClose,
  onSaved,
}: {
  account: Account | null;
  onClose: () => void;
  onSaved: (saved: Account, created: boolean) => void;
}) {
  const [tab, setTab] = useState<DrawerTab>("general");
  const [form, setForm] = useState<AccountForm>(() => formOf(account));
  const [botToken, setBotToken] = useState("");
  const [oaKeys, setOaKeys] = useState<OaKeys>(EMPTY_OA_KEYS);
  /** Created in this drawer already: a failed token step must not create it a second time (409). */
  const [created, setCreated] = useState<string | null>(null);
  const [icons, setIcons] = useState<ReactionIcon[]>([]);
  const [tools, setTools] = useState<string[]>([]);
  const [groups, setGroups] = useState<Group[]>([]);
  const [people, setPeople] = useState<Contact[]>([]);
  const [friends, setFriends] = useState<Friend[]>([]);
  const [syncingGroups, setSyncingGroups] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const initialForm = useMemo(() => formOf(account), [account]);
  const dirty = isFormDirty(initialForm, form, botToken, oaKeys);

  useEffect(() => {
    zalo.reactionIcons().then(setIcons, () => setIcons([]));
    agentTools().then(setTools, () => setTools([]));
  }, []);

  const accountId = account?.id;
  useEffect(() => {
    if (accountId === undefined) return;
    zalo.groups(accountId).then(setGroups, () => setGroups([]));
    zalo.contacts({ account_id: accountId, limit: PEOPLE_SHOWN, offset: 0 }).then(setPeople, () => setPeople([]));
  }, [accountId]);

  // The friends of a personal nick come from Zalo itself: a nick that is not running has none to offer yet.
  const isPersonal = account?.channel === "zalo_personal";
  useEffect(() => {
    if (accountId === undefined || !isPersonal) return;
    zalo.friends(accountId).then(setFriends, () => setFriends([]));
  }, [accountId, isPersonal]);

  function set<K extends keyof AccountForm>(key: K, value: AccountForm[K]) {
    setForm((before) => ({ ...before, [key]: value }));
  }

  async function handleSyncGroups() {
    if (accountId === undefined || syncingGroups) return;
    setSyncingGroups(true);
    setError("");
    try {
      const fresh = await zalo.syncGroups(accountId);
      setGroups(fresh);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setSyncingGroups(false);
    }
  }

  async function save() {
    const creating = account === null && created === null;
    const problem =
      formProblem(form, creating) ??
      (form.channel === "zalo_oa" && oaKeysState(oaKeys) === "partial"
        ? "Nhập đủ bốn khóa OA, hoặc để trống cả bốn."
        : null);
    if (problem) {
      setError(problem);
      return;
    }
    setBusy(true);
    setError("");
    const id = account?.id ?? created ?? form.id;
    try {
      if (creating) {
        await zalo.create({ id: form.id, label: form.label.trim(), channel: form.channel });
        setCreated(form.id);
      }
      let saved = await zalo.update(id, patchOf(form));
      // Credentials last, on their own route: Zalo checks a bot token before it is stored.
      if (form.channel === "zalo_bot" && botToken.trim()) saved = await zalo.setBotToken(id, botToken.trim());
      if (form.channel === "zalo_oa" && oaKeysState(oaKeys) === "complete") saved = await zalo.setOaKeys(id, oaKeys);
      onSaved(saved, account === null);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }

  const mergedPeopleListed = useMemo(
    () => [...new Set([...(account?.allowlist.user_ids ?? []), ...form.allowlistUserIds])],
    [account?.allowlist.user_ids, form.allowlistUserIds],
  );
  const peopleItems = useMemo(
    () => personItems(people, mergedPeopleListed, friends),
    [people, mergedPeopleListed, friends],
  );

  const mergedGroupListed = useMemo(
    () => [
      ...new Set([
        ...(account?.group_allowlist.group_ids ?? []),
        ...(account?.listen_group_ids ?? []),
        ...form.groupAllowlistIds,
        ...form.listenGroupIds,
      ]),
    ],
    [account?.group_allowlist.group_ids, account?.listen_group_ids, form.groupAllowlistIds, form.listenGroupIds],
  );
  const mergedGroupItems = useMemo(() => groupItems(groups, mergedGroupListed), [groups, mergedGroupListed]);

  const allTools = useMemo(
    () => [...new Set([...tools, ...form.disabledTools])],
    [tools, form.disabledTools],
  );
  const totalToolsCount = allTools.length;
  const enabledToolsCount = useMemo(() => {
    const disabled = new Set(form.disabledTools);
    return allTools.filter((t) => !disabled.has(t)).length;
  }, [allTools, form.disabledTools]);

  const oaId = account?.id ?? created ?? form.id.trim();

  const credentialsSection = (
    <>
      {form.channel === "zalo_bot" && (
        <ui.Field
          label={account?.has_credentials ? "Token bot (đã có - nhập mới để thay)" : "Token bot"}
          hint='Mở Zalo, tìm OA "Zalo Bot Manager", chọn "Tạo bot"; token được gửi vào tin nhắn. Zalo kiểm token trước khi lưu.'
        >
          <ui.Input
            type="password"
            autoComplete="off"
            className="font-mono"
            value={botToken}
            placeholder={account?.has_credentials ? "Để trống nếu không đổi" : "123456789:..."}
            onChange={(e) => setBotToken(e.target.value)}
          />
        </ui.Field>
      )}

      {form.channel === "zalo_oa" && (
        <Section title={account?.has_credentials ? "Khóa OA (đã có - nhập đủ bốn để thay)" : "Khóa OA"}>
          {OA_FIELDS.map(({ key, label }) => (
            <ui.Field key={key} label={label}>
              <ui.Input
                type={key === "app_id" ? "text" : "password"}
                autoComplete="off"
                value={oaKeys[key]}
                onChange={(e) => setOaKeys({ ...oaKeys, [key]: e.target.value })}
              />
            </ui.Field>
          ))}
          <p className="text-label text-ink-soft">{CHANNEL_HINT.zalo_oa}</p>
          {oaId && (
            <p className="font-mono text-label text-ink-soft select-all break-all">
              Webhook URL: /v1/hooks/zalo/oa/{oaId}
            </p>
          )}
        </Section>
      )}
    </>
  );

  const instantFeedbackSection = (
    <Section title="Phản hồi tức thì">
      <Switch
        label='Hiện "đang nhập" khi agent xử lý'
        checked={form.typingIndicator}
        onChange={(v) => set("typingIndicator", v)}
      />
      {form.channel === "zalo_bot" ? (
        <p className="text-label text-ink-soft">Zalo Bot API không thả được cảm xúc, tài khoản bot bỏ qua mục này.</p>
      ) : (
        <>
          <Switch
            label="Thả cảm xúc khi nhận tin"
            hint="Báo người nhắn biết agent đã thấy tin"
            checked={form.autoReact}
            onChange={(v) => set("autoReact", v)}
          />
          {form.autoReact && (
            <div className="flex flex-wrap gap-1.5">
              {icons.map((icon) => (
                <button
                  key={icon.key}
                  type="button"
                  title={icon.label}
                  aria-label={icon.label}
                  aria-pressed={form.autoReactIcon === icon.key}
                  onClick={() => set("autoReactIcon", icon.key)}
                  className={`flex h-11 w-11 items-center justify-center rounded-control border text-section sm:h-9 sm:w-9 ${
                    form.autoReactIcon === icon.key
                      ? "border-brand-500 bg-brand-50 ring-2 ring-brand-100"
                      : "border-line hover:bg-tile"
                  }`}
                >
                  {icon.emoji}
                </button>
              ))}
            </div>
          )}
        </>
      )}
    </Section>
  );

  const friendsSection = form.channel === "zalo_personal" && (
    <Section title="Kết bạn">
      <Switch
        label="Tự chấp nhận lời mời kết bạn"
        hint="Tắt thì duyệt tay ở trang Bạn bè"
        checked={form.autoAcceptFriends}
        onChange={(v) => set("autoAcceptFriends", v)}
      />
      {form.autoAcceptFriends && (
        <label className="flex items-center gap-2 text-small text-ink-soft">
          Chờ
          <input
            type="number"
            min={0}
            max={1440}
            value={form.autoAcceptDelay}
            onChange={(e) => set("autoAcceptDelay", clampDelay(Number(e.target.value)))}
            className={`${ui.FIELD_CLASS} w-24!`}
          />
          phút rồi chấp nhận
        </label>
      )}
    </Section>
  );

  if (account === null) {
    const initialGroupPolicy = !form.respondToGroups ? "off" : form.groupAllowlistMode;
    return (
      <Drawer
        title="Thêm tài khoản Zalo"
        onClose={onClose}
        footer={
          <div className="space-y-3">
            {error && <ui.Notice tone="danger">{error}</ui.Notice>}
            <div className="flex items-center justify-end gap-2">
              <ui.Button variant="secondary" disabled={busy} onClick={onClose}>
                Hủy
              </ui.Button>
              <ui.Button busy={busy} onClick={() => void save()}>
                Tạo tài khoản
              </ui.Button>
            </div>
          </div>
        }
      >
        <ui.Field label="ID" hint="Chữ thường, số, gạch ngang; không đổi được sau khi tạo.">
          <ui.Input
            value={form.id}
            disabled={created !== null}
            placeholder="vd: nick-cham-soc"
            onChange={(e) => set("id", e.target.value.trim())}
          />
        </ui.Field>
        <ui.Field label="Loại kênh" hint={`${CHANNEL_HINT[form.channel]} Chốt lúc tạo.`}>
          <ui.Select
            value={form.channel}
            disabled={created !== null}
            onChange={(e) => setForm(withChannel(form, e.target.value as ChannelKind))}
            options={CHANNELS.map((c) => ({ value: c, label: CHANNEL_LABEL[c] }))}
          />
        </ui.Field>
        {form.channel === "zalo_personal" && created === null && (
          <label className="flex items-start gap-2 rounded-tile border border-warning-line bg-warning-soft p-3 text-small text-ink">
            <input
              type="checkbox"
              className="mt-0.5 size-4 shrink-0"
              checked={form.riskAccepted}
              onChange={(e) => set("riskAccepted", e.target.checked)}
            />
            <span>{PERSONAL_RISK}</span>
          </label>
        )}

        <ui.Field label="Tên hiển thị">
          <ui.Input
            value={form.label}
            placeholder="vd: Nick chăm sóc khách hàng"
            onChange={(e) => set("label", e.target.value)}
          />
        </ui.Field>

        {credentialsSection}

        <Section title="Phạm vi trả lời ban đầu">
          <ui.Field label="Người được trả lời">
            <ui.Select
              aria-label="Người được trả lời"
              value={form.allowlistMode}
              onChange={(e) => set("allowlistMode", e.target.value === "list" ? "list" : "all")}
              options={[
                { value: "all", label: "Trả lời tất cả mọi người" },
                { value: "list", label: "Chỉ trả lời user ID trong danh sách" },
              ]}
            />
          </ui.Field>
          <ui.Field label="Trả lời trong nhóm">
            <ui.Select
              aria-label="Trả lời trong nhóm"
              value={initialGroupPolicy}
              onChange={(e) => {
                const next = e.target.value;
                if (next === "off") {
                  set("respondToGroups", false);
                } else {
                  setForm((before) => ({
                    ...before,
                    respondToGroups: true,
                    groupAllowlistMode: next === "list" ? "list" : "all",
                  }));
                }
              }}
              options={[
                { value: "off", label: "Không trả lời trong nhóm" },
                { value: "all", label: "Trả lời trong tất cả các nhóm" },
                { value: "list", label: "Chỉ trả lời trong nhóm thuộc danh sách" },
              ]}
            />
          </ui.Field>
          {form.respondToGroups && (
            <Switch
              label="Nhóm phải @nhắc tên mới trả lời"
              checked={form.groupRequireMention}
              onChange={(v) => set("groupRequireMention", v)}
            />
          )}
          <p className="text-label text-ink-soft">
            Sau khi tạo tài khoản và đăng nhập, mở Sửa để chọn từng người chat 1-1, nhóm lắng nghe và công cụ AI.
          </p>
        </Section>

        {instantFeedbackSection}
        {friendsSection}
      </Drawer>
    );
  }

  const peopleBadge = form.allowlistMode === "all" ? "Tất cả" : `${form.allowlistUserIds.length}`;
  const groupBadge = !form.respondToGroups
    ? `Nghe ${form.listenGroupIds.length}`
    : form.groupAllowlistMode === "all"
      ? `Mọi nhóm · Nghe ${form.listenGroupIds.length}`
      : `TL ${form.groupAllowlistIds.length} · Nghe ${form.listenGroupIds.length}`;
  const toolsBadge = `${enabledToolsCount}/${totalToolsCount}`;

  const tabItems: readonly { id: DrawerTab; label: string; badge?: string }[] = [
    { id: "general", label: "Cài đặt chung" },
    { id: "people", label: "Chat 1-1", badge: peopleBadge },
    { id: "groups", label: "Nhóm Zalo", badge: groupBadge },
    { id: "tools", label: "Công cụ", badge: toolsBadge },
  ];

  const tabBar = (
    <div role="tablist" aria-label="Phân mục cấu hình tài khoản" className="flex flex-wrap gap-1.5">
      {tabItems.map((item) => {
        const active = tab === item.id;
        return (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={active}
            onClick={() => setTab(item.id)}
            className={`inline-flex items-center gap-1.5 rounded-control border px-3 py-1.5 text-small font-medium transition-colors ${
              active
                ? "border-brand-500 bg-brand-50 text-heading ring-1 ring-brand-100"
                : "border-line bg-surface text-ink-soft hover:bg-tile hover:text-ink"
            }`}
          >
            <span>{item.label}</span>
            {item.badge !== undefined && (
              <span
                className={`rounded-full px-1.5 py-0.5 text-micro font-semibold ${
                  active ? "bg-surface text-heading" : "bg-tile text-ink-soft"
                }`}
              >
                {item.badge}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );

  const footerBar = (
    <div className="space-y-3">
      {error && <ui.Notice tone="danger">{error}</ui.Notice>}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          {dirty ? (
            <ui.Badge tone="warning">Có thay đổi chưa lưu</ui.Badge>
          ) : (
            <span className="text-label text-ink-soft">Đã đồng bộ với cấu hình hiện tại</span>
          )}
        </div>
        <div className="flex items-center gap-2">
          <ui.Button variant="secondary" disabled={busy} onClick={onClose}>
            Hủy
          </ui.Button>
          <ui.Button busy={busy} onClick={() => void save()}>
            Lưu thay đổi
          </ui.Button>
        </div>
      </div>
    </div>
  );

  return (
    <Drawer
      wide
      title={`Sửa: ${account.label}`}
      subtitle={`${CHANNEL_LABEL[account.channel]} · ID: ${account.id} · ${account.running ? "Đang chạy" : "Đang dừng"}`}
      tabs={tabBar}
      onClose={onClose}
      footer={footerBar}
    >
      {tab === "general" && (
        <>
          <ui.Field label="Tên hiển thị">
            <ui.Input
              value={form.label}
              placeholder="vd: Nick chăm sóc khách hàng"
              onChange={(e) => set("label", e.target.value)}
            />
          </ui.Field>

          {credentialsSection}

          <div className="grid gap-2.5 sm:grid-cols-3">
            <button
              type="button"
              onClick={() => setTab("people")}
              className="rounded-tile border border-line bg-surface p-3 text-left transition-colors hover:border-brand-500 hover:bg-tile"
            >
              <span className="block text-micro font-semibold tracking-wider text-ink-soft uppercase">Chat 1-1</span>
              <span className="mt-1 block text-small font-semibold text-heading">
                {form.allowlistMode === "all" ? "Trả lời tất cả" : `${form.allowlistUserIds.length} người được chọn`}
              </span>
              <span className="mt-0.5 block text-label text-ink-soft">Mở danh sách người →</span>
            </button>

            <button
              type="button"
              onClick={() => setTab("groups")}
              className="rounded-tile border border-line bg-surface p-3 text-left transition-colors hover:border-brand-500 hover:bg-tile"
            >
              <span className="block text-micro font-semibold tracking-wider text-ink-soft uppercase">Nhóm Zalo</span>
              <span className="mt-1 block text-small font-semibold text-heading">
                {!form.respondToGroups
                  ? "Tắt trả lời nhóm"
                  : form.groupAllowlistMode === "all"
                    ? "Trả lời mọi nhóm"
                    : `${form.groupAllowlistIds.length} nhóm trả lời`}
              </span>
              <span className="mt-0.5 block text-label text-ink-soft">
                Đang nghe {form.listenGroupIds.length} nhóm →
              </span>
            </button>

            <button
              type="button"
              onClick={() => setTab("tools")}
              className="rounded-tile border border-line bg-surface p-3 text-left transition-colors hover:border-brand-500 hover:bg-tile"
            >
              <span className="block text-micro font-semibold tracking-wider text-ink-soft uppercase">Công cụ</span>
              <span className="mt-1 block text-small font-semibold text-heading">
                {totalToolsCount === 0 ? "Chưa có công cụ" : `${enabledToolsCount}/${totalToolsCount} đang bật`}
              </span>
              <span className="mt-0.5 block text-label text-ink-soft">Quản lý quyền công cụ →</span>
            </button>
          </div>

          {instantFeedbackSection}
          {friendsSection}
        </>
      )}

      {tab === "people" && (
        <Section title="Người được trả lời (Chat 1-1)">
          <ui.Select
            aria-label="Người được trả lời (Chat 1-1)"
            value={form.allowlistMode}
            onChange={(e) => set("allowlistMode", e.target.value === "list" ? "list" : "all")}
            options={[
              { value: "all", label: "Trả lời tất cả mọi người" },
              { value: "list", label: "Chỉ trả lời user ID trong danh sách" },
            ]}
          />
          {form.allowlistMode === "all" ? (
            <ui.Notice tone="info">
              Đang bật chế độ trả lời tất cả mọi người nhắn tin 1-1 tới tài khoản này.
            </ui.Notice>
          ) : (
            <PeopleAllowlistPicker
              saved={true}
              items={peopleItems}
              chosen={form.allowlistUserIds}
              totalContactsLoaded={people.length}
              contactsCap={PEOPLE_SHOWN}
              onChange={(next) => set("allowlistUserIds", next)}
            />
          )}
        </Section>
      )}

      {tab === "groups" && (
        <>
          <Section title="Chính sách nhóm">
            <Switch
              label="Trả lời trong nhóm"
              checked={form.respondToGroups}
              onChange={(v) => set("respondToGroups", v)}
            />
            <Switch
              label="Nhóm phải @nhắc tên mới trả lời"
              checked={form.groupRequireMention}
              onChange={(v) => set("groupRequireMention", v)}
            />
            {form.respondToGroups && (
              <ui.Field label="Nhóm được trả lời">
                <ui.Select
                  aria-label="Nhóm được trả lời"
                  value={form.groupAllowlistMode}
                  onChange={(e) => set("groupAllowlistMode", e.target.value === "list" ? "list" : "all")}
                  options={[
                    { value: "all", label: "Trả lời trong tất cả các nhóm" },
                    { value: "list", label: "Chỉ trả lời trong nhóm thuộc danh sách" },
                  ]}
                />
              </ui.Field>
            )}
          </Section>

          <Section title="Nhóm lắng nghe & Nhóm trả lời (Gộp chung)">
            <GroupMatrixPicker
              saved={true}
              canSync={account.channel === "zalo_personal" && account.running}
              syncing={syncingGroups}
              onSync={() => void handleSyncGroups()}
              items={mergedGroupItems}
              respondToGroups={form.respondToGroups}
              groupAllowlistMode={form.groupAllowlistMode}
              replyGroupIds={form.groupAllowlistIds}
              listenGroupIds={form.listenGroupIds}
              onChangeReplyGroups={(next) => set("groupAllowlistIds", next)}
              onChangeListenGroups={(next) => set("listenGroupIds", next)}
            />
          </Section>
        </>
      )}

      {tab === "tools" && (
        <Section title="Công cụ AI được phép dùng trên tài khoản này">
          {totalToolsCount === 0 ? (
            <ui.Notice tone="info">Hiện chưa có công cụ nào từ các plugin đang bật.</ui.Notice>
          ) : (
            <ToolAccessPicker
              availableTools={tools}
              disabledTools={form.disabledTools}
              onChangeDisabled={(next) => set("disabledTools", next)}
            />
          )}
        </Section>
      )}
    </Drawer>
  );
}
