import { createCipheriv, createDecipheriv, createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { z } from 'zod';

const envelopeSchema = z.object({
  v: z.literal(1),
  iv: z.string(),
  tag: z.string(),
  ct: z.string(),
});

const ALGORITHM = 'aes-256-gcm';

/** AES-256-GCM. Output is a JSON envelope (version, iv, auth tag, ciphertext, all base64). */
export function encryptJson(key: Buffer, value: unknown): string {
  const iv = randomBytes(12);
  const cipher = createCipheriv(ALGORITHM, key, iv);
  const ct = Buffer.concat([cipher.update(JSON.stringify(value), 'utf8'), cipher.final()]);
  return JSON.stringify({
    v: 1,
    iv: iv.toString('base64'),
    tag: cipher.getAuthTag().toString('base64'),
    ct: ct.toString('base64'),
  });
}

/** Throws when the key is wrong or the file was tampered with (GCM authentication fails). */
export function decryptJson(key: Buffer, payload: string): unknown {
  const envelope = envelopeSchema.parse(JSON.parse(payload));
  const decipher = createDecipheriv(ALGORITHM, key, Buffer.from(envelope.iv, 'base64'));
  decipher.setAuthTag(Buffer.from(envelope.tag, 'base64'));
  const plain = Buffer.concat([decipher.update(Buffer.from(envelope.ct, 'base64')), decipher.final()]);
  return JSON.parse(plain.toString('utf8'));
}

/** Constant-time string comparison that does not leak the length of the secret. */
export function safeEqual(a: string, b: string): boolean {
  const left = createHash('sha256').update(a).digest();
  const right = createHash('sha256').update(b).digest();
  return timingSafeEqual(left, right);
}

/** Keyed, non-reversible id for a Zalo user, so the local state never stores raw Zalo ids. */
export function contactKey(key: Buffer, zaloId: string): string {
  return createHmac('sha256', key).update(`contact:${zaloId}`).digest('hex');
}
