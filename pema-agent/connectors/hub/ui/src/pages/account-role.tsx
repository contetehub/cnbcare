/** The role of one account on its card: who it answers, and whether it writes first. A change is saved at once. */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { messageOf, useHub } from "../client";
import { ui } from "../sdk";
import type { Account, Choice } from "../types";

export function AccountRole({ account, disabled }: { account: Account; disabled: boolean }) {
  const hub = useHub();
  const queries = useQueryClient();
  const channel = hub.channelOf(account.id);
  const queryKey = hub.keys.role(channel);
  const { data: view, error: unread } = useQuery({ queryKey, queryFn: () => hub.role(channel) });
  const save = useMutation({
    mutationFn: (choice: Choice) => hub.saveRole(channel, choice),
    onMutate: () => queries.cancelQueries({ queryKey }), // a read still under way may hold the old role
    onSuccess: (saved) => queries.setQueryData(queryKey, saved),
  });

  if (unread) return <p className="mt-3 text-small text-ink-soft">Chưa đọc được vai. {messageOf(unread)}</p>;
  if (!view) return <p className="mt-3 text-small text-ink-soft">Đang đọc vai...</p>;

  // What is being saved shows at once; a refusal goes back to the old value.
  const { role, proactive } = save.isPending ? save.variables : view;
  const locked = disabled || save.isPending;
  const takesRole = view.options.length > 0;
  const answersCustomers = !takesRole || view.mode === "customers";
  const offered = view.options.filter((option) => option.mode === "customers");
  const options = [
    { value: "", label: "Chưa gán" },
    ...offered.map((option) => ({ value: option.role, label: option.title })),
  ];
  // A role not offered here (given elsewhere, or its plugin is off) is still the one given.
  if (role !== null && !options.some((option) => option.value === role)) {
    options.push({ value: role, label: view.options.find((option) => option.role === role)?.title ?? role });
  }

  function pick(value: string) {
    const next = view?.options.find((option) => option.role === value);
    save.mutate({ role: value || null, proactive: next?.mode === "customers" && proactive });
  }

  return (
    <div className="mt-3 space-y-3">
      {takesRole && (
        <div className="space-y-2">
          <ui.Field label="Vai nhân sự ảo">
            <ui.Select
              value={role ?? ""}
              disabled={locked}
              onChange={(event) => pick(event.target.value)}
              options={options}
            />
          </ui.Field>
          {view.role === null && (
            <p className="flex flex-wrap items-center gap-2 text-small text-ink-soft">
              <ui.Badge tone="warning">Chưa gán</ui.Badge>
              Trang này đang im lặng. Chọn vai để bắt đầu trả lời.
            </p>
          )}
          {view.mode === "customers" && <p className="text-small text-ink-soft">Trả lời khách nhắn tới.</p>}
          {view.mode === "owners_only" && (
            <p className="text-small text-ink-soft">
              Chỉ nhận lệnh từ {view.owners} người trong danh sách Chủ, qua tin nhắn riêng. Người khác không được trả lời.
            </p>
          )}
        </div>
      )}
      {view.problem !== null && <ui.Notice tone="warning">{view.problem}</ui.Notice>}
      {view.proactive_title !== null && (
        <div className="flex items-center justify-between gap-3">
          <span>
            <span className="block text-small font-medium text-ink">{view.proactive_title}</span>
            <span className="block text-label text-ink-soft">Tự nhắn lại khi khách im lặng.</span>
          </span>
          <ui.Toggle
            checked={proactive}
            disabled={locked || !answersCustomers}
            label={`${view.proactive_title} trên ${account.label}`}
            onChange={(on) => save.mutate({ role, proactive: on })}
          />
        </div>
      )}
      {save.error && <ui.Notice tone="danger">{messageOf(save.error)}</ui.Notice>}
    </div>
  );
}
