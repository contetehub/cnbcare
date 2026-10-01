import { chmod, mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { z } from 'zod';
import type { SafetySettings } from './config.js';
import { decryptJson, encryptJson } from './crypto.js';

async function writeAtomic(path: string, content: string): Promise<void> {
  const tmp = `${path}.tmp`;
  await writeFile(tmp, content, { mode: 0o600 });
  await rename(tmp, path);
  await chmod(path, 0o600).catch(() => undefined); // no-op on Windows
}

async function readOptional(path: string): Promise<string | null> {
  try {
    return await readFile(path, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}

// Shape of what zca-js hands back after a QR login and accepts for `login()`. Kept loose on
// purpose: it is opaque session material, the bridge only stores and replays it.
const credentialSchema = z.object({
  imei: z.string().min(1),
  userAgent: z.string().min(1),
  cookie: z.array(z.record(z.string(), z.unknown())),
  language: z.string().optional(),
});
export type StoredCredential = z.infer<typeof credentialSchema>;

/** Zalo session credential, encrypted at rest with the key from the environment. */
export class CredentialStore {
  private readonly path: string;

  constructor(
    dataDir: string,
    private readonly key: Buffer,
  ) {
    this.path = join(dataDir, 'credential.enc');
  }

  async save(credential: StoredCredential): Promise<void> {
    await mkdir(join(this.path, '..'), { recursive: true, mode: 0o700 });
    await writeAtomic(this.path, encryptJson(this.key, credential));
  }

  /** `null` when nothing is stored; throws when the file cannot be decrypted (wrong key). */
  async load(): Promise<StoredCredential | null> {
    const raw = await readOptional(this.path);
    if (raw === null) return null;
    return credentialSchema.parse(decryptJson(this.key, raw));
  }

  async clear(): Promise<void> {
    await rm(this.path, { force: true });
  }
}

const stateSchema = z.object({
  killSwitch: z.object({
    on: z.boolean(),
    reason: z.string().nullable(),
    changedAt: z.string().nullable(),
  }),
  safety: z
    .object({
      dailyCap: z.number().int().min(0).max(1000),
      windowStart: z.string(),
      windowEnd: z.string(),
      minGapSeconds: z.number().int().min(0),
      maxGapSeconds: z.number().int().min(0),
      requiresFriend: z.boolean(),
    })
    .partial(),
  counter: z.object({ date: z.string(), count: z.number().int().min(0) }),
  /** HMAC of Zalo ids that have messaged this account (never the raw ids). */
  knownContacts: z.array(z.string()),
});
export type PersistedState = z.infer<typeof stateSchema>;

export function emptyState(): PersistedState {
  return {
    killSwitch: { on: false, reason: null, changedAt: null },
    safety: {},
    counter: { date: '', count: 0 },
    knownContacts: [],
  };
}

export type SafetyOverrides = Partial<SafetySettings>;

/** Non-secret runtime state (kill switch, counters, overrides). Survives restarts. */
export class StateStore {
  private readonly path: string;

  constructor(dataDir: string) {
    this.path = join(dataDir, 'state.json');
  }

  async load(): Promise<PersistedState> {
    const raw = await readOptional(this.path);
    if (raw === null) return emptyState();
    const parsed = stateSchema.safeParse(JSON.parse(raw));
    // A corrupt state file must not silently re-enable sending: fail closed with the kill switch on.
    if (!parsed.success) {
      const state = emptyState();
      state.killSwitch = { on: true, reason: 'state_file_unreadable', changedAt: null };
      return state;
    }
    return parsed.data;
  }

  async save(state: PersistedState): Promise<void> {
    await mkdir(join(this.path, '..'), { recursive: true, mode: 0o700 });
    await writeAtomic(this.path, JSON.stringify(state));
  }
}
