import type { CrmChannel, CrmTask } from "./api";

export type TaskChannelFilter = CrmChannel | "other";

/**
 * CrmTaskOut has no channel field yet (open item for the BE), so the channel is read from the
 * suggested action text the rules produce ("Gọi điện ...", "Nhắn Zalo ...", "Gửi SMS ...").
 */
export function inferTaskChannel(task: Pick<CrmTask, "suggested_action">): TaskChannelFilter {
  const text = task.suggested_action.toLowerCase();
  if (text.includes("zalo")) return "zalo";
  if (text.includes("sms")) return "sms";
  if (text.includes("gọi") || text.includes("điện thoại")) return "call";
  return "other";
}

/** Tasks the clinic sends by hand: Zalo or SMS text that staff copy and mark done. */
export function isManualSendTask(task: Pick<CrmTask, "suggested_action">): boolean {
  const channel = inferTaskChannel(task);
  return channel === "zalo" || channel === "sms";
}

/** Copy text to the clipboard. Returns false when the browser refuses. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
