/** The people whose private messages to one account are orders, served on the channel `ops-<channel>`. */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";

import { messageOf, useHub } from "../client";
import { ui } from "../sdk";
import type { Account, OpsOwner } from "../types";

/** The agent's limits (`owners.rs`): it answers 422 past them. The rows are counted over every channel. */
const MAX_ROWS = 20;
const MAX_USER_ID = 128;
const MAX_LABEL = 60;

export function AccountOwners({ account, disabled }: { account: Account; disabled: boolean }) {
  const hub = useHub();
  const queries = useQueryClient();
  const channel = hub.channelOf(account.id);
  const [userId, setUserId] = useState("");
  const [label, setLabel] = useState("");
  const { data: owners, error: unread } = useQuery({ queryKey: hub.keys.owners, queryFn: hub.owners });

  const save = useMutation({
    // A save replaces the list of every channel: start from the stored one, and one save at a time.
    scope: { id: "owners" },
    mutationFn: async (change: (stored: OpsOwner[]) => OpsOwner[]) => hub.saveOwners(change(await hub.owners())),
    onSuccess: (saved) => {
      queries.setQueryData(hub.keys.owners, saved);
      return queries.invalidateQueries({ queryKey: hub.keys.role(channel) }); // it counts the owners
    },
  });

  const mine = owners?.filter((owner) => owner.channel === channel) ?? [];
  const locked = disabled || save.isPending || !owners;
  const wanted = userId.trim();
  const known = mine.some((owner) => owner.user_id === wanted);
  const full = (owners?.length ?? 0) >= MAX_ROWS;

  function add(event: FormEvent) {
    event.preventDefault();
    if (locked || !wanted || known || full) return;
    const owner = { channel, user_id: wanted, label: label.trim() };
    save.mutate((stored) => [...stored, owner], {
      onSuccess: () => {
        setUserId("");
        setLabel("");
      },
    });
  }

  function remove(owner: OpsOwner) {
    if (!window.confirm(`Bỏ quyền ra lệnh của "${owner.label || owner.user_id}" trên trang "${account.label}"?`)) return;
    save.mutate((stored) => stored.filter((row) => row.channel !== channel || row.user_id !== owner.user_id));
  }

  return (
    <div className="mt-4 space-y-3 rounded-tile border border-line p-4">
      <div>
        <p className="text-small font-medium text-ink">Danh sách Chủ</p>
        <p className="text-label text-ink-soft">
          Người trong danh sách nhắn riêng tới trang này thì được Điều hành phục vụ, qua kênh{" "}
          <span className="font-mono break-all">ops-{channel}</span>. Trống là tắt.
        </p>
      </div>
      {unread && <ui.Notice tone="danger">Chưa đọc được danh sách Chủ. {messageOf(unread)}</ui.Notice>}
      {!owners && !unread && <p className="text-small text-ink-soft">Đang tải danh sách Chủ...</p>}
      {owners && mine.length === 0 && <p className="text-small text-ink-soft">Chưa có ai.</p>}
      {mine.length > 0 && (
        <ul className="divide-y divide-line">
          {mine.map((owner) => (
            <li key={owner.user_id} className="flex flex-wrap items-center justify-between gap-3 py-2">
              <div className="min-w-0">
                {owner.label && <p className="text-small font-medium break-words text-ink">{owner.label}</p>}
                <p className="font-mono text-label break-all text-ink-soft">{owner.user_id}</p>
              </div>
              <ui.Button variant="ghost" disabled={locked} onClick={() => remove(owner)}>
                Xóa
              </ui.Button>
            </li>
          ))}
        </ul>
      )}
      <form className="space-y-3" onSubmit={add}>
        <div className="grid gap-3 sm:grid-cols-2">
          <ui.Field label="Mã người dùng" error={known ? "Người này đã có trong danh sách." : undefined}>
            <ui.Input
              className="font-mono"
              value={userId}
              maxLength={MAX_USER_ID}
              disabled={locked}
              onChange={(event) => setUserId(event.target.value)}
            />
          </ui.Field>
          <ui.Field label="Ghi chú">
            <ui.Input
              value={label}
              maxLength={MAX_LABEL}
              placeholder="Ví dụ: Chủ phòng khám"
              disabled={locked}
              onChange={(event) => setLabel(event.target.value)}
            />
          </ui.Field>
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <ui.Button
            type="submit"
            variant="secondary"
            busy={save.isPending}
            disabled={locked || !wanted || known || full}
          >
            Thêm Chủ
          </ui.Button>
          {full && (
            <span className="text-small text-ink-soft">Đã đủ {MAX_ROWS} người, tính chung mọi kênh.</span>
          )}
        </div>
      </form>
      {save.error && <ui.Notice tone="danger">Chưa lưu. {messageOf(save.error)}</ui.Notice>}
    </div>
  );
}
