import { ThreadType } from 'zca-js';
import type { InboundMessageEvent } from './events.js';
import { EVENT_SCHEMA } from './events.js';
import { MAX_TEXT_LENGTH } from './outbox.js';
import { toVnIso } from './safety.js';

/** The slice of a zca-js `Message` the bridge reads (structural, so tests need no library objects). */
export interface RawZaloMessage {
  type: number;
  isSelf: boolean;
  threadId: string;
  data: {
    msgId: string;
    uidFrom: string;
    dName: string;
    ts: string;
    content: unknown;
  };
}

/**
 * Turns a zca-js message into the BE envelope. Only one-to-one messages from a patient are
 * forwarded: group chats and the account's own messages return `null`. Anything that is not plain
 * text (image, sticker, voice, file) becomes `kind: 'unsupported'` with no text.
 */
export function toInboundEvent(message: RawZaloMessage, now: Date): InboundMessageEvent | null {
  if (message.type !== Number(ThreadType.User) || message.isSelf) return null;
  const { data } = message;
  const isText = typeof data.content === 'string' && data.content.length > 0;
  const sentAtMs = Number(data.ts);
  const receivedAt = Number.isFinite(sentAtMs) && sentAtMs > 0 ? new Date(sentAtMs) : now;
  return {
    schema: EVENT_SCHEMA,
    type: 'message',
    update_id: `zp:${data.msgId}`,
    external_message_id: data.msgId,
    conversation_ref: message.threadId,
    sender_ref: data.uidFrom,
    sender_display_name: data.dName === '' ? null : data.dName,
    kind: isText ? 'text' : 'unsupported',
    text: isText ? (data.content as string).slice(0, MAX_TEXT_LENGTH) : null,
    received_at: toVnIso(receivedAt),
  };
}
