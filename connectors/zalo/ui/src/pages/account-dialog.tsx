/** Create or change an account: its kind (at creation only), credentials, who it answers and how it behaves. */
import {
  type ComponentProps,
  type CSSProperties,
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

import { ChoicePicker } from "../choice-picker";
import { agentTools, messageOf, zalo } from "../client";
import {
  type AccountForm,
  CHANNEL_HINT,
  CHANNEL_LABEL,
  EMPTY_OA_KEYS,
  PERSONAL_RISK,
  chosenFirst,
  clampDelay,
  formOf,
  formProblem,
  groupItems,
  oaKeysState,
  patchOf,
  personItems,
  withChannel,
} from "../logic";
import { FormDialog, Section, Switch, useMedia } from "../parts";
import { ui } from "../sdk";
import type { Account, ChannelKind, Contact, Friend, Group, OaKeys, ReactionIcon } from "../types";

/** The people a form lists: the most recent ones who wrote to the account (the Danh bạ page pages through all). */
const PEOPLE_SHOWN = 200;

/** Above this many tools the form offers a filter. */
const FILTER_TOOLS_FROM = 12;

const LOADING = "Đang tải danh sách...";

const GROUP_HINTS = {
  unsaved: "Tạo tài khoản và đăng nhập trước. Nhóm nào nhắn tới sẽ hiện ở đây để bạn bật; nhóm mới mặc định tắt.",
  empty: "Chưa thấy nhóm nào. Một nhóm hiện ở đây sau tin nhắn đầu tiên của nhóm đó; nhóm mới mặc định tắt.",
};

const PEOPLE_HINTS = {
  unsaved: "Tạo tài khoản và đăng nhập trước. Ai nhắn tới sẽ hiện ở đây để bạn bật; người mới mặc định tắt.",
  empty: "Chưa có ai nhắn tới. Một người hiện ở đây sau tin nhắn đầu tiên của họ; người mới mặc định tắt.",
};

const CHANNELS: readonly ChannelKind[] = ["zalo_personal", "zalo_bot", "zalo_oa"];

const OA_FIELDS: readonly { key: keyof OaKeys; label: string }[] = [
  { key: "app_id", label: "App ID" },
  { key: "app_secret", label: "App secret" },
  { key: "oa_secret_key", label: "OA secret key (kiểm chữ ký webhook)" },
  { key: "refresh_token", label: "Refresh token (OAuth v4)" },
];

const NO_IDS: readonly string[] = [];

// The sizes the layout stands on are inline: the dashboard's stylesheet is built apart from this script.
const FIELDS: CSSProperties = {
  display: "grid",
  gap: 16,
  alignItems: "start",
  gridTemplateColumns: "repeat(auto-fill, minmax(min(100%, 340px), 1fr))",
};
const FULL_ROW: CSSProperties = { gridColumn: "1 / -1" };
const COLUMN: CSSProperties = { display: "flex", flexDirection: "column", gap: 12, flex: "1 0 auto" };
const FILL: CSSProperties = { display: "flex", flexDirection: "column", gap: 10, minWidth: 0 };

export function AccountDialog({
  account,
  onClose,
  onSaved,
}: {
  account: Account | null;
  onClose: () => void;
  onSaved: (saved: Account, created: boolean) => void;
}) {
  const [form, setForm] = useState<AccountForm>(() => formOf(account));
  const [botToken, setBotToken] = useState("");
  const [oaKeys, setOaKeys] = useState<OaKeys>(EMPTY_OA_KEYS);
  /** Created in this dialog already: a failed token step must not create it a second time (409). */
  const [created, setCreated] = useState<string | null>(null);
  const [icons, setIcons] = useState<ReactionIcon[]>([]);
  // Null until the answer is back.
  const [tools, setTools] = useState<string[] | null>(null);
  const [groups, setGroups] = useState<Group[] | null>(null);
  const [people, setPeople] = useState<Contact[] | null>(null);
  const [friends, setFriends] = useState<Friend[] | null>(null);
  const [toolQuery, setToolQuery] = useState("");
  const wide = useMedia("(min-width: 1024px)");
  const bodyRef = useRef<HTMLDivElement>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  /** Closing was asked for with changes not saved: the footer asks what to do with them. */
  const [leaving, setLeaving] = useState(false);
  const [opened] = useState(() => JSON.stringify(patchOf(form)));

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

  async function save() {
    const creating = account === null && created === null;
    const problem =
      formProblem(form, creating) ??
      (form.channel === "zalo_oa" && oaKeysState(oaKeys) === "partial" ? "Nhập đủ bốn khóa OA, hoặc để trống cả bốn." : null);
    if (problem) {
      setError(problem);
      bodyRef.current?.scrollTo({ top: 0 });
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

  const dirty =
    JSON.stringify(patchOf(form)) !== opened ||
    botToken.trim() !== "" ||
    oaKeysState(oaKeys) !== "empty" ||
    (account === null && form.id !== "");

  function close() {
    if (busy) return;
    if (dirty) setLeaving(true);
    else onClose();
  }

  // The lists are ordered by what the account had when the form opened, so a line never moves when it is switched.
  const savedPeople = account?.allowlist.user_ids ?? NO_IDS;
  const savedReply = account?.group_allowlist.group_ids ?? NO_IDS;
  const savedListen = account?.listen_group_ids ?? NO_IDS;
  const peopleItems = useMemo(
    () => (people ? chosenFirst(personItems(people, savedPeople, friends ?? []), savedPeople) : []),
    [people, friends, savedPeople],
  );
  const groupLines = useMemo(() => {
    const saved = [...new Set([...savedReply, ...savedListen])];
    return groups ? chosenFirst(groupItems(groups, saved), saved) : [];
  }, [groups, savedReply, savedListen]);

  const friendsLoading = isPersonal && friends === null;
  const emptyText = (hints: { unsaved: string; empty: string }, loading: boolean) => (
    <Hint>{account === null ? hints.unsaved : loading ? LOADING : hints.empty}</Hint>
  );
  const peopleNotes = [
    friendsLoading && "Đang tải thêm bạn bè của nick...",
    people !== null &&
      people.length >= PEOPLE_SHOWN &&
      `Chỉ lấy ${PEOPLE_SHOWN} người nhắn gần nhất. Người nhắn cũ hơn bật ở trang Danh bạ.`,
  ].filter(Boolean);

  // A tool that is off but not offered now (its plugin is off) keeps its line, so it can be switched on again.
  const savedOff = account?.disabled_tools ?? NO_IDS;
  const allTools = tools ? [...tools, ...savedOff.filter((tool) => !tools.includes(tool))] : [];
  const toolNeedle = toolQuery.trim().toLowerCase();
  const toolsShown = allTools.filter((tool) => tool.toLowerCase().includes(toolNeedle));

  const oaId = account?.id ?? created ?? form.id.trim();

  const general = (
    <div style={{ ...FIELDS, maxWidth: account && form.channel === "zalo_personal" ? 520 : 960 }}>
      {account === null && (
        <>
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
            <label
              className="flex items-start gap-2 rounded-tile border border-warning-line bg-warning-soft p-3 text-small text-ink"
              style={FULL_ROW}
            >
              <input
                type="checkbox"
                className="mt-0.5 size-4 shrink-0"
                checked={form.riskAccepted}
                onChange={(e) => set("riskAccepted", e.target.checked)}
              />
              <span>{PERSONAL_RISK}</span>
            </label>
          )}
        </>
      )}
      {account && form.channel === "zalo_personal" ? (
        <label style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "6px 16px" }}>
          <span className="text-small font-medium text-ink">Tên hiển thị</span>
          <ui.Input value={form.label} placeholder="vd: Nick chăm sóc khách hàng" onChange={(e) => set("label", e.target.value)} style={{ flex: "1 1 200px", minWidth: 0 }} />
        </label>
      ) : (
        <ui.Field label="Tên hiển thị">
          <ui.Input value={form.label} placeholder="vd: Nick chăm sóc khách hàng" onChange={(e) => set("label", e.target.value)} />
        </ui.Field>
      )}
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
        <div style={FULL_ROW}>
          <Section title={account?.has_credentials ? "Khóa OA (đã có - nhập đủ bốn để thay)" : "Khóa OA"}>
            <div style={FIELDS}>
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
            </div>
            <p className="text-label text-ink-soft">{CHANNEL_HINT.zalo_oa}</p>
            {oaId && (
              <p className="font-mono text-label text-ink-soft select-all break-all">
                Webhook URL: /v1/hooks/zalo/oa/{oaId}
              </p>
            )}
          </Section>
        </div>
      )}
    </div>
  );

  const peopleBody = (
    <div style={FILL}>
      <RadioOptions
        label="Người được trả lời"
        value={form.allowlistMode}
        onChange={(mode) => set("allowlistMode", mode)}
        options={[
          { value: "all", label: "Tất cả mọi người" },
          { value: "list", label: "Chỉ người đã chọn" },
        ]}
      />
      {form.allowlistMode === "all" ? (
        <Hint>
          Tài khoản trả lời tất cả người nhắn riêng.
          {form.allowlistUserIds.length > 0 &&
            ` Danh sách ${form.allowlistUserIds.length} người đã chọn vẫn được giữ, dùng lại khi bạn chuyển về chế độ danh sách.`}
        </Hint>
      ) : (
        <>
          <Hint>Chỉ trả lời tin nhắn riêng của những người bạn chọn.</Hint>
          <ChoicePicker
            label="Danh sách người được trả lời"
            noun="người"
            searchPlaceholder="Tìm tên người hoặc ID"
            items={peopleItems}
            viewportRef={bodyRef}
            columns={[
              {
                key: "allow",
                label: "Trả lời",
                chosen: form.allowlistUserIds,
                onChange: (next) => set("allowlistUserIds", next),
              },
            ]}
            empty={emptyText(PEOPLE_HINTS, people === null || friendsLoading)}
            footnote={peopleNotes.length > 0 ? peopleNotes.join(" ") : undefined}
          />
        </>
      )}
    </div>
  );

  const groupsBody = (
    <div style={{ ...FILL, gap: 6 }}>
      <div style={{ display: "grid", alignItems: "center", gap: "6px 20px", gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 230px), 1fr))", maxWidth: form.respondToGroups ? 660 : 360 }}>
        <ui.Select
          aria-label="Cách trả lời trong nhóm"
          value={form.respondToGroups ? form.groupAllowlistMode : "none"}
          options={[
            { value: "none", label: "Không trả lời trong nhóm" },
            { value: "all", label: "Trả lời tất cả các nhóm" },
            { value: "list", label: "Chỉ trả lời nhóm đã chọn" },
          ]}
          onChange={(e) => {
            const mode = e.target.value;
            setForm((before) => ({
              ...before,
              respondToGroups: mode !== "none",
              groupAllowlistMode: mode === "all" || mode === "list" ? mode : before.groupAllowlistMode,
            }));
          }}
        />
        {form.respondToGroups && (
          <SwitchRow
            label="Chỉ trả lời khi được @nhắc tên"
            checked={form.groupRequireMention}
            onChange={(v) => set("groupRequireMention", v)}
          />
        )}
      </div>
      <Hint>Trả lời để trợ lý nhắn trong nhóm. Lắng nghe để ghi nhớ tin nhắn.</Hint>
      <ChoicePicker
        label="Danh sách nhóm"
        noun="nhóm"
        searchPlaceholder="Tìm tên nhóm hoặc ID"
        items={groupLines}
        viewportRef={bodyRef}
        columns={[
          {
            key: "reply",
            label: "Trả lời",
            chosen: form.groupAllowlistIds,
            onChange: (next) => set("groupAllowlistIds", next),
            disabled: !form.respondToGroups,
            allOn: form.respondToGroups && form.groupAllowlistMode === "all",
          },
          {
            key: "listen",
            label: "Lắng nghe",
            chosen: form.listenGroupIds,
            onChange: (next) => set("listenGroupIds", next),
          },
        ]}
        empty={emptyText(GROUP_HINTS, groups === null)}
      />
    </div>
  );

  const repliesBody = (
    <div style={{ ...FIELDS, maxWidth: 960 }}>
      <Section title="Phản hồi tức thì">
        <SwitchRow
          label='Hiện "đang nhập" khi trợ lý xử lý'
          checked={form.typingIndicator}
          onChange={(v) => set("typingIndicator", v)}
        />
        {form.channel === "zalo_bot" ? (
          <p className="text-label text-ink-soft">Zalo Bot API không thả được cảm xúc, tài khoản bot bỏ qua mục này.</p>
        ) : (
          <>
            <SwitchRow
              label="Thả cảm xúc khi nhận tin"
              hint="Báo người nhắn biết trợ lý đã thấy tin"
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
                    className={`flex items-center justify-center rounded-control border text-section ${
                      form.autoReactIcon === icon.key ? "border-brand-500 bg-brand-50 ring-2 ring-brand-100" : "border-line hover:bg-tile"
                    }`}
                    style={{ width: 44, height: 44 }}
                  >
                    {icon.emoji}
                  </button>
                ))}
              </div>
            )}
          </>
        )}
      </Section>

      {form.channel === "zalo_personal" && (
        <Section title="Kết bạn">
          <SwitchRow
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
                className={ui.FIELD_CLASS}
                style={{ width: 96 }}
              />
              phút rồi chấp nhận
            </label>
          )}
        </Section>
      )}
    </div>
  );

  const toolsBody = (
    <div style={COLUMN}>
      <Hint>Chọn những công cụ trợ lý được phép dùng khi trả lời qua tài khoản này.</Hint>
      {allTools.length > FILTER_TOOLS_FROM && (
        <div style={{ maxWidth: 480 }}>
          <ui.Input
            type="search"
            aria-label="Tìm công cụ theo tên"
            placeholder="Lọc theo tên"
            value={toolQuery}
            onChange={(e) => setToolQuery(e.target.value)}
          />
        </div>
      )}
      {toolsShown.length === 0 && <Hint>{`Không có công cụ nào khớp "${toolQuery.trim()}".`}</Hint>}
      <div style={{ display: "grid", gap: 8, gridTemplateColumns: "repeat(auto-fill, minmax(min(100%, 260px), 1fr))" }}>
        {toolsShown.map((tool) => (
          <div key={tool} className="border-b border-line" style={{ padding: "4px 0" }}>
            <SwitchRow
              label={tool}
              hint={tools?.includes(tool) ? undefined : "Tính năng cung cấp công cụ này đang tắt"}
              checked={!form.disabledTools.includes(tool)}
              onChange={(on) =>
                set("disabledTools", on ? form.disabledTools.filter((t) => t !== tool) : [...form.disabledTools, tool])
              }
            />
          </div>
        ))}
      </div>
    </div>
  );

  const repliesOn = [
    form.typingIndicator,
    form.autoReact && form.channel !== "zalo_bot",
    form.autoAcceptFriends && form.channel === "zalo_personal",
  ].filter(Boolean).length;
  const replyCount = !form.respondToGroups
    ? "Không trả lời"
    : `Trả lời ${form.groupAllowlistMode === "all" ? "tất cả" : form.groupAllowlistIds.length}`;

  return (
    <FormDialog
      title={account ? "Sửa tài khoản Zalo" : "Thêm tài khoản Zalo"}
      subtitle={account ? `${account.label} · ${CHANNEL_LABEL[account.channel]} · ${account.id}` : undefined}
      onClose={close}
      footer={
        leaving ? (
          <FooterRow
            key="leaving" // its own buttons, so the first one takes the focus
            left={
              <p role="alert" className="text-small font-semibold text-ink">
                Bỏ các thay đổi chưa lưu?
              </p>
            }
          >
            <ui.Button variant="secondary" autoFocus onClick={() => setLeaving(false)}>
              Tiếp tục sửa
            </ui.Button>
            <ui.Button variant="danger" onClick={onClose}>
              Bỏ thay đổi
            </ui.Button>
          </FooterRow>
        ) : (
          <FooterRow
            key="saving"
            left={
              error ? (
                <ui.Notice tone="danger">{error}</ui.Notice>
              ) : (
                dirty && <p className="text-small text-ink-soft">Có thay đổi chưa lưu</p>
              )
            }
          >
            <ui.Button variant="secondary" disabled={busy} onClick={close}>
              Hủy
            </ui.Button>
            <ui.Button busy={busy} onClick={() => void save()}>
              {account ? "Lưu thay đổi" : "Tạo tài khoản"}
            </ui.Button>
          </FooterRow>
        )
      }
    >
      <div ref={bodyRef} style={{ flex: 1, minHeight: 0, overflowY: "auto", padding: wide ? "16px 28px" : "16px" }}>
        <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          {general}
          <div
            className="border-t border-line"
            style={{ display: "grid", gridTemplateColumns: wide ? "minmax(0, 43fr) minmax(0, 57fr)" : "minmax(0, 1fr)", gap: wide ? 28 : 24, paddingTop: 14, alignItems: "start" }}
          >
            <section aria-label="Người được trả lời" style={{ ...FILL, gap: 12 }}>
              <PanelHeading
                title="Người được trả lời"
                summary={form.allowlistMode === "all" ? "Tất cả mọi người" : `${form.allowlistUserIds.length.toLocaleString("vi-VN")} người đã chọn`}
              />
              {peopleBody}
            </section>
            <section
              aria-label="Nhóm"
              className={wide ? "border-l border-line" : "border-t border-line"}
              style={{ ...FILL, gap: 12, paddingLeft: wide ? 28 : 0, paddingTop: wide ? 0 : 20 }}
            >
              <PanelHeading title="Nhóm" summary={`${replyCount} · Lắng nghe ${form.listenGroupIds.length.toLocaleString("vi-VN")}`} />
              {groupsBody}
            </section>
          </div>
          <div className="border-t border-line" style={{ paddingTop: 4 }}>
            <Expandable title="Phản hồi và kết bạn" summary={`${repliesOn} tính năng đang bật`}>
              {repliesBody}
            </Expandable>
            {allTools.length > 0 && (
              <Expandable title="Công cụ" summary={`${form.disabledTools.length} công cụ đang tắt`}>
                {toolsBody}
              </Expandable>
            )}
          </div>
        </div>
      </div>
    </FormDialog>
  );
}

function PanelHeading({ title, summary }: { title: string; summary: string }) {
  return (
    <div style={{ display: "flex", flexWrap: "wrap", alignItems: "baseline", gap: "4px 12px" }}>
      <h3 className="text-heading font-bold" style={{ fontSize: 19, lineHeight: 1.4 }}>{title}</h3>
      <span className="text-small font-medium text-brand-700" style={{ marginLeft: "auto" }}>{summary}</span>
    </div>
  );
}

function Expandable({ title, summary, children }: { title: string; summary: string; children: ReactNode }) {
  return (
    <details className="border-b border-line">
      <summary className="text-ink font-semibold" style={{ cursor: "pointer", padding: "12px 0", fontSize: 15 }}>
        <span style={{ marginLeft: 6 }}>{title}</span>
        <span className="text-small text-ink-soft font-normal" style={{ marginLeft: 12 }}>{summary}</span>
      </summary>
      <div style={{ padding: "4px 0 16px" }}>{children}</div>
    </details>
  );
}

/** A compact radio group whose full labels are clickable. */
function RadioOptions<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (next: T) => void;
}) {
  const name = useId();
  return (
    <div
      role="radiogroup"
      aria-label={label}
      style={{ flex: "none", display: "flex", flexWrap: "wrap", gap: "4px 16px" }}
    >
      {options.map((option) => (
        <label
          key={option.value}
          className={`text-small ${option.value === value ? "font-semibold text-heading" : "text-ink"}`}
          style={{ display: "flex", alignItems: "center", gap: 8, minHeight: 34, cursor: "pointer" }}
        >
          <input
            type="radio"
            name={name}
            checked={option.value === value}
            onChange={() => onChange(option.value)}
            style={{ flex: "none", width: 18, height: 18, accentColor: "var(--color-brand-500)" }}
          />
          {option.label}
        </label>
      ))}
    </div>
  );
}

/** A switch whose whole line can be pressed, tall enough for a finger. */
function SwitchRow(props: ComponentProps<typeof Switch>) {
  return (
    <label style={{ display: "grid", alignItems: "center", minHeight: 36, cursor: "pointer", overflowWrap: "anywhere" }}>
      <Switch {...props} />
    </label>
  );
}

function Hint({ children }: { children: ReactNode }) {
  return (
    <p className="text-small text-ink-soft" style={{ flex: "none" }}>
      {children}
    </p>
  );
}

/** What the footer says on the left, its buttons on the right; the buttons go under it when there is no room. */
function FooterRow({ left, children }: { left: ReactNode; children: ReactNode }) {
  return (
    <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 12 }}>
      {left && <div style={{ flex: "1 1 220px", minWidth: 0, maxHeight: 120, overflowY: "auto" }}>{left}</div>}
      <div style={{ display: "flex", flexWrap: "wrap", justifyContent: "flex-end", gap: 8, marginLeft: "auto" }}>{children}</div>
    </div>
  );
}

