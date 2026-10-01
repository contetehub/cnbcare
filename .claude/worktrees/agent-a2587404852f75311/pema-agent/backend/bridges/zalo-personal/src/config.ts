import { isIP } from 'node:net';
import { z } from 'zod';

const HHMM = /^([01]\d|2[0-3]):[0-5]\d$/;

const boolFlag = z
  .enum(['true', 'false', '1', '0'])
  .transform((value) => value === 'true' || value === '1');

const envSchema = z.object({
  ZALO_PERSONAL_ENABLED: boolFlag.default(false),
  ZALO_BRIDGE_HOST: z.string().default('127.0.0.1'),
  ZALO_BRIDGE_PORT: z.coerce.number().int().min(1).max(65535).default(8787),
  ZALO_BRIDGE_SERVICE_TOKEN: z.string().min(32, 'service token must be at least 32 characters'),
  ZALO_BRIDGE_BE_TOKEN: z.string().min(32, 'BE webhook token must be at least 32 characters'),
  ZALO_BRIDGE_CREDENTIAL_KEY: z.string().min(1, 'credential key is required'),
  ZALO_BRIDGE_DATA_DIR: z.string().default('./data'),
  ZALO_BRIDGE_BE_WEBHOOK_URL: z.url(),
  ZALO_BRIDGE_DAILY_CAP: z.coerce.number().int().min(0).max(1000).default(60),
  ZALO_BRIDGE_SEND_WINDOW_START: z.string().regex(HHMM).default('08:00'),
  ZALO_BRIDGE_SEND_WINDOW_END: z.string().regex(HHMM).default('20:00'),
  ZALO_BRIDGE_MIN_GAP_SECONDS: z.coerce.number().int().min(0).max(3600).default(20),
  ZALO_BRIDGE_MAX_GAP_SECONDS: z.coerce.number().int().min(0).max(3600).default(90),
  ZALO_BRIDGE_REQUIRES_FRIEND: boolFlag.default(true),
  ZALO_BRIDGE_MAX_CONSECUTIVE_SEND_FAILURES: z.coerce.number().int().min(1).max(20).default(3),
});

export interface SafetySettings {
  /** Max proactive messages per Vietnam calendar day. 0 disables proactive sending. */
  dailyCap: number;
  /** Local (+07:00) HH:MM bounds. Start > end means a window that crosses midnight. */
  windowStart: string;
  windowEnd: string;
  minGapSeconds: number;
  maxGapSeconds: number;
  /** Recipient must be a friend or must have messaged the account before. */
  requiresFriend: boolean;
}

export interface BridgeConfig {
  enabled: boolean;
  host: string;
  port: number;
  serviceToken: string;
  beToken: string;
  credentialKey: Buffer;
  dataDir: string;
  beWebhookUrl: string;
  safety: SafetySettings;
  maxConsecutiveSendFailures: number;
}

export class ConfigError extends Error {}

/** True for loopback, RFC 1918, CGNAT (Tailscale 100.64/10), link-local and unique-local addresses. */
export function isPrivateHost(host: string): boolean {
  if (host === 'localhost') return true;
  const family = isIP(host);
  if (family === 4) {
    const parts = host.split('.').map(Number);
    const a = parts[0] ?? 0;
    const b = parts[1] ?? 0;
    return (
      a === 127 ||
      a === 10 ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) ||
      (a === 169 && b === 254) ||
      (a === 100 && b >= 64 && b <= 127)
    );
  }
  if (family === 6) {
    const lower = host.toLowerCase();
    return lower === '::1' || lower.startsWith('fc') || lower.startsWith('fd') || lower.startsWith('fe80');
  }
  return false;
}

function parseCredentialKey(raw: string): Buffer {
  const key = Buffer.from(raw, 'base64');
  if (key.length !== 32) {
    throw new ConfigError('ZALO_BRIDGE_CREDENTIAL_KEY must be base64 of exactly 32 bytes');
  }
  return key;
}

export function loadConfig(env: Record<string, string | undefined>): BridgeConfig {
  const parsed = envSchema.safeParse(env);
  if (!parsed.success) {
    // Only the names of the offending variables, never their values (they may be secrets).
    const names = [...new Set(parsed.error.issues.map((issue) => String(issue.path[0])))];
    throw new ConfigError(`invalid bridge configuration: ${names.join(', ')}`);
  }
  const values = parsed.data;
  if (!isPrivateHost(values.ZALO_BRIDGE_HOST)) {
    throw new ConfigError('ZALO_BRIDGE_HOST must be loopback or a private-network address');
  }
  if (values.ZALO_BRIDGE_MIN_GAP_SECONDS > values.ZALO_BRIDGE_MAX_GAP_SECONDS) {
    throw new ConfigError('ZALO_BRIDGE_MIN_GAP_SECONDS must not exceed ZALO_BRIDGE_MAX_GAP_SECONDS');
  }
  if (values.ZALO_BRIDGE_SERVICE_TOKEN === values.ZALO_BRIDGE_BE_TOKEN) {
    throw new ConfigError('service token and BE webhook token must be different');
  }
  return {
    enabled: values.ZALO_PERSONAL_ENABLED,
    host: values.ZALO_BRIDGE_HOST,
    port: values.ZALO_BRIDGE_PORT,
    serviceToken: values.ZALO_BRIDGE_SERVICE_TOKEN,
    beToken: values.ZALO_BRIDGE_BE_TOKEN,
    credentialKey: parseCredentialKey(values.ZALO_BRIDGE_CREDENTIAL_KEY),
    dataDir: values.ZALO_BRIDGE_DATA_DIR,
    beWebhookUrl: values.ZALO_BRIDGE_BE_WEBHOOK_URL,
    safety: {
      dailyCap: values.ZALO_BRIDGE_DAILY_CAP,
      windowStart: values.ZALO_BRIDGE_SEND_WINDOW_START,
      windowEnd: values.ZALO_BRIDGE_SEND_WINDOW_END,
      minGapSeconds: values.ZALO_BRIDGE_MIN_GAP_SECONDS,
      maxGapSeconds: values.ZALO_BRIDGE_MAX_GAP_SECONDS,
      requiresFriend: values.ZALO_BRIDGE_REQUIRES_FRIEND,
    },
    maxConsecutiveSendFailures: values.ZALO_BRIDGE_MAX_CONSECUTIVE_SEND_FAILURES,
  };
}
