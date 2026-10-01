/**
 * Wire format of what the bridge POSTs to the BE webhook (`/webhooks/zalo/{slug}/zalo_personal`).
 * The Python adapter (`app/adapters/zalo/personal.py`) parses the same envelope; keep both in step
 * and bump `schema` on any breaking change.
 */
export const EVENT_SCHEMA = 'pema.zalo_personal.v1';

/** Mirrors `pema_contracts.admin.BridgeState`. */
export type BridgeState = 'not_configured' | 'awaiting_qr' | 'connected' | 'blocked' | 'down';

/** Mirrors the channel related members of `pema_contracts.errors.ErrorCode`. */
export type GuardCode =
  | 'channel_kill_switch_on'
  | 'channel_daily_cap_reached'
  | 'channel_outside_send_window'
  | 'channel_recipient_not_reachable'
  | 'channel_unavailable'
  | 'validation_failed';

export interface InboundMessageEvent {
  schema: typeof EVENT_SCHEMA;
  type: 'message';
  update_id: string;
  external_message_id: string;
  conversation_ref: string;
  sender_ref: string;
  sender_display_name: string | null;
  kind: 'text' | 'unsupported';
  text: string | null;
  received_at: string;
}

export interface BridgeStateEvent {
  schema: typeof EVENT_SCHEMA;
  type: 'bridge_state';
  state: BridgeState;
  reason: string;
  occurred_at: string;
}

export interface DeliveryEvent {
  schema: typeof EVENT_SCHEMA;
  type: 'delivery';
  job_id: string;
  status: 'sent' | 'failed' | 'rejected';
  external_message_id: string | null;
  error_code: GuardCode | null;
  occurred_at: string;
}

export type BridgeEvent = InboundMessageEvent | BridgeStateEvent | DeliveryEvent;
