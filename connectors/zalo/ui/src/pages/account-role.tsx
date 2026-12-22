/** The role of one account on its card: who it answers, and whether it writes first. A change is saved at once. */
import { useEffect, useRef, useState } from "react";

import { assignments, messageOf } from "../client";
import { ui } from "../sdk";
import type { Account, Assignment } from "../types";

type Choice = Pick<Assignment, "role" | "proactive">;

export function AccountRole({ account, disabled }: { account: Account; disabled: boolean }) {
  const channel = `zalo-${account.id}`;
  const [view, setView] = useState<Assignment | null>(null);
  const [unread, setUnread] = useState(false);
  /** What is being saved: shown at once, dropped when the answer comes, so a refusal goes back to the old value. */
  const [pending, setPending] = useState<Choice | null>(null);
  const [error, setError] = useState("");
  const latest = useRef(0);

  // `account` is a new object each time the list is read again, so "Làm mới" reads the role again too.
  useEffect(() => {
    const mine = ++latest.current;
    assignments.get(channel).then(
      (read) => {
        if (mine !== latest.current) return;
        setView(read);
        setUnread(false);
      },
      () => {
        if (mine === latest.current) setUnread(true);
      },
    );
  }, [account, channel]);

  async function save(choice: Choice) {
    setPending(choice);
    setError("");
    try {
      const saved = await assignments.save(channel, choice);
      latest.current++; // a read still under way may hold the old role
      setView(saved);
      setUnread(false);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setPending(null);
    }
  }

  if (unread) return <p className="mt-3 text-small text-ink-soft">Chưa đọc được vai</p>;
  if (!view) return null;

  const { role, proactive } = pending ?? view;
  const locked = disabled || pending !== null;
  // An account that is off is unknown to the agent, which may then offer roles to a bot too: the kind decides here.
  const takesRole = account.channel === "zalo_personal" && view.options.length > 0;
  const answersCustomers = !takesRole || view.mode === "customers";
  const options = [
    { value: "", label: "Chưa gán vai" },
    ...view.options.map((option) => ({ value: option.role, label: option.title })),
  ];
  // A role whose plugin is off is not offered any more, but it is still the one given.
  if (role !== null && !options.some((option) => option.value === role)) options.push({ value: role, label: role });

  function pick(value: string) {
    const next = view?.options.find((option) => option.role === value);
    void save({ role: value || null, proactive: next?.mode === "customers" && proactive });
  }

  return (
    <div className="mt-3 space-y-3">
      {takesRole && (
        <div className="space-y-2">
          <ui.Field label="Vai">
            <ui.Select
              value={role ?? ""}
              disabled={locked}
              onChange={(event) => pick(event.target.value)}
              options={options}
            />
          </ui.Field>
          {view.role === null && (
            <p className="flex flex-wrap items-center gap-2 text-small text-ink-soft">
              <ui.Badge tone="warning">Chưa gán vai</ui.Badge>
              Zalo này đang im lặng. Chọn vai để bắt đầu trả lời.
            </p>
          )}
          {view.mode === "customers" && <p className="text-small text-ink-soft">Trả lời khách nhắn tới.</p>}
          {view.mode === "owners_only" && (
            <>
              <p className="text-small text-ink-soft">
                Chỉ nhận lệnh từ {view.owners} người trong danh sách, qua tin nhắn riêng. Người khác không được trả lời.{" "}
                <a href="/admin/agent/plugins/zalo" className="font-medium text-link hover:underline">
                  Sửa danh sách
                </a>
              </p>
              {view.owners === 0 && (
                <ui.Notice tone="warning">Chưa có ai được ra lệnh, Zalo này sẽ không trả lời ai.</ui.Notice>
              )}
            </>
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
            onChange={(on) => void save({ role, proactive: on })}
          />
        </div>
      )}
      {error && <ui.Notice tone="danger">{error}</ui.Notice>}
    </div>
  );
}
