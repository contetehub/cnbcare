/** Plays a customer who writes to the sandbox page; the answer goes to the outbox like any other. */
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";

import { messageOf, useHub } from "../client";
import { ui } from "../sdk";

export function SandboxChat({ disabled }: { disabled: boolean }) {
  const hub = useHub();
  const queries = useQueryClient();
  const [userId, setUserId] = useState("sandbox-khach-1");
  const [userName, setUserName] = useState("Khách thử");
  const [text, setText] = useState("");
  const send = useMutation({
    mutationFn: hub.sandboxMessage,
    onSuccess: () => queries.invalidateQueries({ queryKey: hub.keys.outbox }),
  });
  const ready = !disabled && userId.trim() !== "" && userName.trim() !== "" && text.trim() !== "";

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!ready || send.isPending) return;
    send.mutate(
      { user_id: userId.trim(), user_name: userName.trim(), text: text.trim() },
      { onSuccess: () => setText("") },
    );
  }

  return (
    <form className="mt-4 space-y-3 rounded-tile border border-line p-4" onSubmit={submit}>
      <div>
        <p className="text-small font-medium text-ink">Giả lập khách nhắn tin</p>
        <p className="text-label text-ink-soft">
          Tin đi vào agent như tin thật, không gửi ra Facebook. Đổi mã khách để mở cuộc chat khác.
        </p>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <ui.Field label="Tên khách">
          <ui.Input value={userName} onChange={(event) => setUserName(event.target.value)} />
        </ui.Field>
        <ui.Field label="Mã khách">
          <ui.Input className="font-mono" value={userId} onChange={(event) => setUserId(event.target.value)} />
        </ui.Field>
      </div>
      <ui.Field label="Nội dung">
        <textarea
          className={ui.FIELD_CLASS}
          rows={3}
          value={text}
          placeholder="Ví dụ: Cho em đặt lịch khám da chiều mai"
          onChange={(event) => setText(event.target.value)}
        />
      </ui.Field>
      {disabled && <p className="text-small text-ink-soft">Bật trang này để gửi tin thử.</p>}
      {send.error && <ui.Notice tone="danger">{messageOf(send.error)}</ui.Notice>}
      {send.isSuccess && (
        <ui.Notice tone="success">
          Đã nhận tin. Câu trả lời của agent hiện ở trang Hàng đợi gửi; chưa gán vai thì agent không trả lời.
        </ui.Notice>
      )}
      <ui.Button type="submit" busy={send.isPending} disabled={!ready}>
        Gửi tin thử
      </ui.Button>
    </form>
  );
}
