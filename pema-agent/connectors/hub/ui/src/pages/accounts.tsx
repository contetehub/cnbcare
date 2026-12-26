/** The pages of this channel: add, switch on or off, change the token, delete, and what the agent does on each. */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";

import { messageOf, useHub } from "../client";
import { ui } from "../sdk";
import type { Account, Credentials, Plugin } from "../types";
import { AccountOwners } from "./account-owners";
import { AccountRole } from "./account-role";
import { SandboxChat } from "./sandbox-chat";

const SANDBOX_ID = "fb-sandbox-pema";

const TEXT: Record<Plugin, { title: string; subtitle: string; pageId: string; pageIdHint: string; token: string }> = {
  pancake: {
    title: "Tài khoản Pancake/Facebook",
    subtitle: "Các trang Facebook nối qua Pancake mà agent nói chuyện qua",
    pageId: "ID trang",
    pageIdHint: "ID của trang trên Pancake.",
    token: "Page Access Token của Pancake",
  },
  tiktok: {
    title: "Tài khoản TikTok",
    subtitle: "Các tài khoản TikTok Business mà agent nói chuyện qua",
    pageId: "Business ID",
    pageIdHint: "ID của tài khoản TikTok Business.",
    token: "Access Token",
  },
};

export function AccountsPage() {
  const hub = useHub();
  const queries = useQueryClient();
  const [adding, setAdding] = useState(false);
  const { data: accounts, error, isFetching } = useQuery({ queryKey: hub.keys.accounts, queryFn: hub.accounts });
  const text = TEXT[hub.plugin];

  return (
    <div>
      <ui.PageHeader
        title={text.title}
        subtitle={text.subtitle}
        aside={
          <div className="flex gap-2">
            <ui.Button
              variant="secondary"
              busy={isFetching}
              onClick={() => void queries.invalidateQueries({ queryKey: hub.keys.all })}
            >
              Làm mới
            </ui.Button>
            <ui.Button disabled={adding} onClick={() => setAdding(true)}>
              Thêm trang
            </ui.Button>
          </div>
        }
      />
      <div className="space-y-4">
        {error && <ui.Notice tone="danger">{messageOf(error)}</ui.Notice>}
        {adding && <AddAccount onClose={() => setAdding(false)} />}
        {!accounts && !error && <ui.Empty>Đang tải danh sách trang...</ui.Empty>}
        {accounts?.length === 0 && <ui.Empty>Chưa có trang nào. Bấm "Thêm trang" để bắt đầu.</ui.Empty>}
        {hub.plugin === "pancake" && accounts && !accounts.some((account) => account.id === SANDBOX_ID) && (
          <ui.Notice tone="warning">
            Connector chưa trả về trang có sẵn FB Sandbox · Pema Clinic nên chưa giả lập được tin khách.
          </ui.Notice>
        )}
        {accounts?.map((account) => (
          <AccountCard key={account.id} account={account} />
        ))}
      </div>
    </div>
  );
}

/** The token inputs; what is typed here is sent once and never shown again. */
function useCredentials() {
  const { plugin } = useHub();
  const [access, setAccess] = useState("");
  const [refresh, setRefresh] = useState("");
  const value: Credentials = { access_token: access.trim() };
  if (plugin === "tiktok" && refresh.trim()) value.refresh_token = refresh.trim();

  const fields = (
    <>
      <ui.Field label={TEXT[plugin].token} hint="Token được lưu mã hóa và không hiện lại.">
        <ui.Input
          type="password"
          autoComplete="off"
          className="font-mono"
          value={access}
          onChange={(event) => setAccess(event.target.value)}
        />
      </ui.Field>
      {plugin === "tiktok" && (
        <ui.Field label="Refresh Token" hint="Để trống thì phải nhập lại Access Token khi hết hạn.">
          <ui.Input
            type="password"
            autoComplete="off"
            className="font-mono"
            value={refresh}
            onChange={(event) => setRefresh(event.target.value)}
          />
        </ui.Field>
      )}
    </>
  );
  return { value, fields, ready: value.access_token !== "" };
}

function AddAccount({ onClose }: { onClose: () => void }) {
  const hub = useHub();
  const queries = useQueryClient();
  const text = TEXT[hub.plugin];
  const [pageId, setPageId] = useState("");
  const [label, setLabel] = useState("");
  const credentials = useCredentials();
  const create = useMutation({
    mutationFn: hub.create,
    gcTime: 0, // the cache would keep the token
    onSuccess: () => queries.invalidateQueries({ queryKey: hub.keys.accounts }),
  });
  const ready = pageId.trim() !== "" && label.trim() !== "" && credentials.ready;

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!ready || create.isPending) return;
    create.mutate({ page_id: pageId.trim(), label: label.trim(), ...credentials.value }, { onSuccess: onClose });
  }

  return (
    <ui.Card title="Thêm trang">
      <form className="space-y-3" onSubmit={submit}>
        <div className="grid gap-3 sm:grid-cols-2">
          <ui.Field label="Tên hiển thị">
            <ui.Input value={label} onChange={(event) => setLabel(event.target.value)} />
          </ui.Field>
          <ui.Field label={text.pageId} hint={text.pageIdHint}>
            <ui.Input className="font-mono" value={pageId} onChange={(event) => setPageId(event.target.value)} />
          </ui.Field>
          {credentials.fields}
        </div>
        {create.error && <ui.Notice tone="danger">{messageOf(create.error)}</ui.Notice>}
        <div className="flex flex-wrap gap-2">
          <ui.Button type="submit" busy={create.isPending} disabled={!ready}>
            Lưu trang
          </ui.Button>
          <ui.Button type="button" variant="secondary" disabled={create.isPending} onClick={onClose}>
            Hủy
          </ui.Button>
        </div>
      </form>
    </ui.Card>
  );
}

function ChangeToken({ account, onClose }: { account: Account; onClose: () => void }) {
  const hub = useHub();
  const queries = useQueryClient();
  const credentials = useCredentials();
  const save = useMutation({
    mutationFn: (body: Credentials) => hub.setToken(account.id, body),
    gcTime: 0, // the cache would keep the token
    onSuccess: () => queries.invalidateQueries({ queryKey: hub.keys.accounts }),
  });

  function submit(event: FormEvent) {
    event.preventDefault();
    if (credentials.ready && !save.isPending) save.mutate(credentials.value, { onSuccess: onClose });
  }

  return (
    <form className="mt-4 space-y-3 rounded-tile border border-line p-4" onSubmit={submit}>
      {credentials.fields}
      {save.error && <ui.Notice tone="danger">{messageOf(save.error)}</ui.Notice>}
      <div className="flex flex-wrap gap-2">
        <ui.Button type="submit" busy={save.isPending} disabled={!credentials.ready}>
          Lưu token
        </ui.Button>
        <ui.Button type="button" variant="secondary" disabled={save.isPending} onClick={onClose}>
          Hủy
        </ui.Button>
      </div>
    </form>
  );
}

function AccountCard({ account }: { account: Account }) {
  const hub = useHub();
  const queries = useQueryClient();
  const [changingToken, setChangingToken] = useState(false);
  const channel = hub.channelOf(account.id);

  const refresh = () => queries.invalidateQueries({ queryKey: hub.keys.accounts });
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => hub.update(account.id, { enabled }),
    onSuccess: refresh,
  });
  const remove = useMutation({
    mutationFn: async () => {
      // The role outlives the account on the agent: take it away first, so the same id starts without one.
      try {
        queries.setQueryData(hub.keys.role(channel), await hub.saveRole(channel, { role: null, proactive: false }));
      } catch (err) {
        throw new Error(`Chưa gỡ được vai nên chưa xóa trang. ${messageOf(err)}`);
      }
      await hub.remove(account.id);
    },
    onSuccess: refresh,
  });
  const busy = toggle.isPending || remove.isPending;
  const error = remove.error ?? toggle.error;

  function confirmRemove() {
    if (!window.confirm(`Xóa trang "${account.label}"? Token đã lưu cũng bị xóa.`)) return;
    toggle.reset();
    remove.mutate();
  }

  return (
    <ui.Card
      title={
        <span className="flex flex-wrap items-center gap-2">
          {account.label}
          {account.builtin && <ui.Badge tone="info">Giả lập</ui.Badge>}
          {account.running ? <ui.Badge tone="success">Đang chạy</ui.Badge> : <ui.Badge>Đang dừng</ui.Badge>}
          {!account.builtin && (
            <ui.Badge tone={account.has_credentials ? "success" : "warning"}>
              {account.has_credentials ? "Có token" : "Chưa có token"}
            </ui.Badge>
          )}
        </span>
      }
      aside={
        <ui.Toggle
          checked={account.enabled}
          disabled={busy}
          label={`Bật trang ${account.label}`}
          onChange={(on) => {
            remove.reset();
            toggle.mutate(on);
          }}
        />
      }
    >
      <p className="font-mono text-label break-all text-ink-soft">{account.channel}</p>
      {!account.builtin && (
        <p className="text-label break-all text-ink-soft">
          {TEXT[hub.plugin].pageId}: <span className="font-mono">{account.page_id}</span>
        </p>
      )}
      <AccountRole account={account} disabled={busy} />
      <AccountOwners account={account} disabled={busy} />
      {hub.plugin === "pancake" && account.id === SANDBOX_ID && <SandboxChat disabled={busy || !account.enabled} />}
      {account.warning && (
        <div className="mt-3">
          <ui.Notice tone="warning">{account.warning}</ui.Notice>
        </div>
      )}
      {error && (
        <div className="mt-3">
          <ui.Notice tone="danger">{messageOf(error)}</ui.Notice>
        </div>
      )}
      {changingToken && <ChangeToken account={account} onClose={() => setChangingToken(false)} />}
      {!account.builtin && (
        <div className="mt-4 flex flex-wrap gap-2">
          <ui.Button variant="secondary" disabled={busy || changingToken} onClick={() => setChangingToken(true)}>
            {account.has_credentials ? "Đổi token" : "Nhập token"}
          </ui.Button>
          <ui.Button variant="danger" busy={remove.isPending} disabled={busy} onClick={confirmRemove}>
            Xóa
          </ui.Button>
        </div>
      )}
    </ui.Card>
  );
}
