/** The state of the chat with the assistant that writes items: the transcript, sending a turn, starting over. */
import { useCallback, useState } from "react";

import { messageOf, skills } from "../client";
import type { Choices } from "../types";
import type { ChatItem } from "./draft-card";

export type ChatMessage =
  | { id: number; role: "user"; text: string }
  | { id: number; role: "assistant"; text: string; items: ChatItem[] }
  | { id: number; role: "error"; text: string };

/**
 * Browsers expose `crypto.randomUUID` only in secure contexts (https or localhost), so a page opened over plain
 * http (for example a Tailscale address) would crash on it. `crypto.getRandomValues` exists everywhere, so build
 * the same RFC 4122 version-4 UUID from it when `randomUUID` is missing.
 */
function newConversation(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function useChat(known: Choices) {
  const [conversation, setConversation] = useState(newConversation);
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [busy, setBusy] = useState(false);

  const append = useCallback(
    (message: (id: number) => ChatMessage) => setMessages((before) => [...before, message(before.length)]),
    [],
  );

  const send = useCallback(
    async (text: string) => {
      const said = text.trim();
      if (said === "" || busy) return;
      append((id) => ({ id, role: "user", text: said }));
      setBusy(true);
      try {
        const answer = await skills.chat(conversation, said, known);
        const items = answer.items.map(({ item, before_version }) => ({ item, beforeVersion: before_version }));
        append((id) => ({ id, role: "assistant", text: answer.reply, items }));
      } catch (err) {
        append((id) => ({ id, role: "error", text: messageOf(err) }));
      } finally {
        setBusy(false);
      }
    },
    [append, busy, conversation, known],
  );

  /** Replaces one saved item inside the transcript (after "Dùng", "Bỏ" or "Hoàn tác"). */
  const updateItem = useCallback((messageId: number, next: ChatItem) => {
    setMessages((before) =>
      before.map((message) =>
        message.id === messageId && message.role === "assistant"
          ? { ...message, items: message.items.map((entry) => (entry.item.id === next.item.id ? next : entry)) }
          : message,
      ),
    );
  }, []);

  const restart = useCallback(() => {
    setConversation(newConversation());
    setMessages([]);
  }, []);

  return { messages, busy, send, updateItem, restart };
}
