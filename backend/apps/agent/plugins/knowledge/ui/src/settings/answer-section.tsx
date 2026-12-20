/** Trả lời có kiểm: luôn bật, lượt của khách chạy luồng trả lời có kiểm (tìm trước, kiểm từng con số); trang này chỉ đặt câu khi không chắc. */
import { useState } from "react";

import { knowledge } from "../client";
import { ui } from "../sdk";
import { SectionCard, type SectionProps, useSectionRun } from "./section-card";

export function AnswerSection({ settings, onSaved }: SectionProps) {
  const saved = settings.answer;
  const [reply, setReply] = useState(saved.unsure_reply);
  const { busy, message, run } = useSectionRun();
  const changed = reply.trim() !== saved.unsure_reply;
  const replyOk = reply.trim().length >= 1 && reply.trim().length <= 500;

  const save = () =>
    run("save", async () => {
      const next = await knowledge.saveSettings({ answer: { unsure_reply: reply.trim() } });
      onSaved(next);
      setReply(next.answer.unsure_reply);
      return { tone: "success", text: "Đã lưu câu khi không chắc." };
    });

  return (
    <SectionCard
      title="Trả lời có kiểm"
      intro="Luôn bật. Agent tìm trong kho trước khi trả lời, rồi code kiểm từng con số của câu trả lời với dữ kiện tìm được. Số không có trong dữ kiện thì agent viết lại; vẫn sai thì gửi câu bên dưới."
      saveDisabled={!changed || !replyOk}
      saveBusy={busy === "save"}
      onSave={() => void save()}
      message={message}
    >
      <ui.Field label="Câu khi không chắc" hint="Gửi khi hai lần viết lại vẫn nêu con số không có trong dữ kiện (tối đa 500 ký tự)">
        <ui.Input aria-label="Câu khi không chắc" value={reply} maxLength={500} onChange={(event) => setReply(event.target.value)} />
      </ui.Field>
    </SectionCard>
  );
}
