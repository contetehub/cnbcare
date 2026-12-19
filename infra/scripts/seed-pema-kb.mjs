#!/usr/bin/env node
/**
 * Pema Demo Knowledge Base Seeder (`seed-pema-kb.mjs`)
 * Pure Node.js/Bun ESM script:
 * - Idempotently creates/updates the 7 Pema services via Knowledge Admin API.
 * - Reads D01_*.md .. D22_*.md in order (UTF-8), parses frontmatter `audience`
 *   (`patient` for D01..D18, `staff` for D19..D22), calls preview + confirm.
 * - Supports --token / --cookie / env / --email + --password, or in-RAM short-lived
 *   HS256 JWT signing from local Docker Postgres + agent sealing key.
 * - Never prints secrets, keys, cookies, or tokens to stdout/stderr.
 */

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const DEFAULT_KB_DIR = path.resolve(__dirname, "..", "..", "kb-samples", "pema-demo");
const DEFAULT_BASE_URL = "http://127.0.0.1:18088";
const FALLBACK_PROXY_URL = "http://127.0.0.1:3010/agent";
const DEFAULT_PG_CONTAINER = "contete-agent-postgres-1";
const DEFAULT_AGENT_CONTAINER = "contete-agent-agent-1";
const SESSION_COOKIE_NAME = "contete_session";
const JWT_ISSUER = "contete-agent";
const JWT_TTL_SECONDS = 600;
const REQUEST_TIMEOUT_MS = 60_000;

const VALID_AUDIENCES = new Set(["patient", "staff"]);
const VALID_LIFECYCLES = new Set(["active", "draft", "superseded", "expired", "adversarial"]);
const SERVICE_CODE_RE = /^[A-Z0-9_]{1,40}$/;
const DOC_FILE_RE = /^D(\d{2})_.*\.md$/i;
const ISO_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

const PEMA_SERVICES = [
  {
    code: "CONSULT",
    name: "Tư vấn da liễu",
    aliases: ["tư vấn", "khám da", "thăm khám bác sĩ"],
    description: "Thăm khám và tư vấn da liễu tại Pema.",
    branches: ["PEMA-HN", "PEMA-HCM"],
    enabled: true,
  },
  {
    code: "LASER_NAM",
    name: "Laser điều trị nám",
    aliases: ["LASER-NAM", "điều trị nám", "laser nám", "nám mảng", "nám hỗn hợp", "NAM10"],
    description: "Liệu trình laser điều trị nám da tại Pema.",
    branches: ["PEMA-HN", "PEMA-HCM"],
    enabled: true,
  },
  {
    code: "LASER_HORI",
    name: "Laser điều trị bớt Hori",
    aliases: ["LASER-HORI", "bớt Hori", "nám đốm Hori", "Hori", "HORI8"],
    description: "Liệu trình laser điều trị bớt sắc tố Hori tại Pema.",
    branches: ["PEMA-HN"],
    enabled: true,
  },
  {
    code: "LASER_TANNHANG",
    name: "Laser tàn nhang, đồi mồi",
    aliases: ["LASER-TANNHANG", "tàn nhang", "đồi mồi"],
    description: "Liệu trình laser xử lý tàn nhang và đồi mồi tại Pema.",
    branches: ["PEMA-HN"],
    enabled: true,
  },
  {
    code: "MUN",
    name: "Điều trị mụn",
    aliases: ["trị mụn", "chăm sóc mụn", "gói mụn"],
    description: "Dịch vụ điều trị và chăm sóc da mụn tại Pema.",
    branches: ["PEMA-HN", "PEMA-HCM"],
    enabled: true,
  },
  {
    code: "PEEL",
    name: "Peel da nhẹ",
    aliases: ["peel da", "thay da sinh học nhẹ"],
    description: "Dịch vụ peel da và thay da sinh học nhẹ tại Pema.",
    branches: ["PEMA-HN", "PEMA-HCM"],
    enabled: true,
  },
  {
    code: "FACIAL",
    name: "Chăm sóc da cơ bản",
    aliases: ["chăm sóc da", "facial cơ bản"],
    description: "Dịch vụ chăm sóc da cơ bản định kỳ tại Pema.",
    branches: ["PEMA-HN", "PEMA-HCM"],
    enabled: true,
  },
];

function redactSecrets(input) {
  return String(input ?? "")
    .replace(/eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+/g, "[REDACTED_JWT]")
    .replace(/Bearer\s+[^\s"']+/gi, "Bearer [REDACTED]")
    .replace(/contete_session=[^;\s"']+/gi, "contete_session=[REDACTED]")
    .replace(/pak_[A-Za-z0-9_-]+/g, "[REDACTED_KEY]")
    .replace(/cnb_ch_[A-Za-z0-9_-]+/g, "[REDACTED_KEY]")
    .replace(/\b[0-9a-f]{64}\b/gi, "[REDACTED_HEX]");
}

function writeOut(obj) {
  process.stdout.write(redactSecrets(JSON.stringify(obj, null, 2)) + "\n");
}

function writeErr(obj, exitCode = 1) {
  process.stderr.write(redactSecrets(JSON.stringify(obj, null, 2)) + "\n");
  process.exit(exitCode);
}

function normalizeHttpUrl(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return parsed.origin + parsed.pathname.replace(/\/+$/, "");
  } catch {
    return null;
  }
}

function printHelp() {
  process.stdout.write(
    [
      "Pema Demo Knowledge Base Seeder (seed-pema-kb.mjs)",
      "",
      "Usage:",
      "  node infra/scripts/seed-pema-kb.mjs [options]",
      "",
      "Options:",
      `  --dir <path>              Folder containing D01_*.md..D22_*.md (default: ${DEFAULT_KB_DIR})`,
      `  --base-url <url>          Agent gateway or frontend proxy URL (default: ${DEFAULT_BASE_URL})`,
      "  --cookie <value>          Session cookie value or contete_session=... header",
      "  --token <jwt>             Bearer JWT or admin token",
      "  --email <email>           Dashboard email (used with --password)",
      "  --password <password>     Dashboard password (used with --email)",
      `  --pg-container <name>     Local Postgres container for auto JWT (default: ${DEFAULT_PG_CONTAINER})`,
      `  --agent-container <name>  Local agent container for sealing key (default: ${DEFAULT_AGENT_CONTAINER})`,
      "  --force                   Re-confirm documents even if identical content is active",
      "  -h, --help                Show this help",
      "",
    ].join("\n"),
  );
}

function parseArgs(argv) {
  const flags = {
    dir: DEFAULT_KB_DIR,
    baseUrl: DEFAULT_BASE_URL,
    baseUrlExplicit: false,
    cookie: null,
    token: null,
    email: null,
    password: null,
    pgContainer: DEFAULT_PG_CONTAINER,
    agentContainer: DEFAULT_AGENT_CONTAINER,
    force: false,
    help: false,
  };

  const take = (idx, name) => {
    const val = argv[idx + 1];
    if (val === undefined) {
      writeErr({ ok: false, error: `Thiếu giá trị cho tham số ${name}.` }, 2);
    }
    return val;
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dir") {
      flags.dir = path.resolve(take(i, arg));
      i += 1;
    } else if (arg === "--base-url") {
      flags.baseUrl = take(i, arg);
      flags.baseUrlExplicit = true;
      i += 1;
    } else if (arg === "--cookie") {
      flags.cookie = take(i, arg);
      i += 1;
    } else if (arg === "--token") {
      flags.token = take(i, arg);
      i += 1;
    } else if (arg === "--email") {
      flags.email = take(i, arg);
      i += 1;
    } else if (arg === "--password") {
      flags.password = take(i, arg);
      i += 1;
    } else if (arg === "--pg-container") {
      flags.pgContainer = take(i, arg);
      i += 1;
    } else if (arg === "--agent-container") {
      flags.agentContainer = take(i, arg);
      i += 1;
    } else if (arg === "--force") {
      flags.force = true;
    } else if (arg === "-h" || arg === "--help") {
      flags.help = true;
    } else {
      writeErr({ ok: false, error: `Tham số không được hỗ trợ: ${arg}` }, 2);
    }
  }
  return flags;
}

function extractCookieToken(rawCookie) {
  const trimmed = String(rawCookie ?? "").trim();
  if (!trimmed) return null;
  if (!trimmed.includes("=")) return trimmed;
  for (const part of trimmed.split(";")) {
    const idx = part.indexOf("=");
    if (idx < 0) continue;
    const name = part.slice(0, idx).trim();
    const val = part.slice(idx + 1).trim();
    if (name === SESSION_COOKIE_NAME && val) {
      return val;
    }
  }
  return null;
}

function base64UrlEncode(buf) {
  return Buffer.from(buf)
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

function signHs256Jwt(signingKey, email, tokenVersion) {
  const nowSec = Math.floor(Date.now() / 1000);
  const header = base64UrlEncode(JSON.stringify({ alg: "HS256", typ: "JWT" }));
  const payload = base64UrlEncode(
    JSON.stringify({
      sub: email,
      ver: Number.isFinite(tokenVersion) ? tokenVersion : 1,
      iss: JWT_ISSUER,
      iat: nowSec,
      exp: nowSec + JWT_TTL_SECONDS,
    }),
  );
  const signingInput = `${header}.${payload}`;
  const sig = crypto
    .createHmac("sha256", Buffer.from(signingKey, "utf8"))
    .update(signingInput, "utf8")
    .digest();
  return `${signingInput}.${base64UrlEncode(sig)}`;
}

function decryptSealedSecret(keyHex, sealedB64) {
  const cleanHex = String(keyHex ?? "").trim();
  if (!/^[0-9a-f]{64}$/i.test(cleanHex)) {
    throw new Error("Khóa giải mã không đúng định dạng 64 ký tự hex.");
  }
  const raw = Buffer.from(String(sealedB64 ?? "").trim(), "base64");
  if (raw.length < 28) {
    throw new Error("Dữ liệu khóa niêm phong không hợp lệ.");
  }
  const iv = raw.subarray(0, 12);
  const tag = raw.subarray(12, 28);
  const ciphertext = raw.subarray(28);
  const keyBuf = Buffer.from(cleanHex, "hex");
  const decipher = crypto.createDecipheriv("aes-256-gcm", keyBuf, iv);
  decipher.setAuthTag(tag);
  const plain = Buffer.concat([decipher.update(ciphertext), decipher.final()]);
  return plain.toString("utf8");
}

function readLocalSealingKey(agentContainer) {
  const fromEnv = process.env.AGENT_SECRET_ENCRYPTION_KEY?.trim();
  if (fromEnv && /^[0-9a-f]{64}$/i.test(fromEnv)) {
    return fromEnv;
  }

  try {
    const out = execFileSync("docker", ["exec", agentContainer, "cat", "/data/secret.key"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 10_000,
    }).trim();
    if (/^[0-9a-f]{64}$/i.test(out)) {
      return out;
    }
  } catch {
    // Fall through to local service home fallback.
  }

  const localKeyPath = path.join(os.homedir(), ".contete-agent", "secret.key");
  if (fs.existsSync(localKeyPath)) {
    const out = fs.readFileSync(localKeyPath, "utf8").trim();
    if (/^[0-9a-f]{64}$/i.test(out)) {
      return out;
    }
  }
  return null;
}

function runPsqlScalar(pgContainer, sql) {
  return execFileSync(
    "docker",
    ["exec", pgContainer, "psql", "-U", "postgres", "-d", "cnb_agent", "-At", "-c", sql],
    {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 15_000,
    },
  ).trim();
}

function mintLocalDockerJwt(pgContainer, agentContainer) {
  const sealedSigningKey = runPsqlScalar(
    pgContainer,
    "SELECT value #>> '{}' FROM agent_rt.agent_plugin_record WHERE plugin = 'web' AND key = 'signing-key' ORDER BY updated_at DESC LIMIT 1;",
  );
  if (!sealedSigningKey) {
    throw new Error(
      "Chưa có bản ghi signing-key trong Postgres; hãy đăng nhập dashboard ít nhất một lần hoặc truyền --token/--cookie.",
    );
  }

  const userRow = runPsqlScalar(
    pgContainer,
    "SELECT (value->>'email') || E'\\t' || COALESCE(value->>'token_version', '1') FROM agent_rt.agent_plugin_record WHERE plugin = 'web' AND key LIKE 'user:%' ORDER BY updated_at ASC LIMIT 1;",
  );
  if (!userRow) {
    throw new Error("Chưa có tài khoản dashboard nào trong Postgres (user:*).");
  }

  const [email, verRaw] = userRow.split("\t");
  const tokenVersion = Number.parseInt(verRaw || "1", 10);
  if (!email) {
    throw new Error("Không đọc được email tài khoản quản trị từ Postgres.");
  }

  const sealingKeyHex = readLocalSealingKey(agentContainer);
  if (!sealingKeyHex) {
    throw new Error(
      "Không tìm thấy khóa giải mã /data/secret.key để giải mã signing-key; hãy truyền --token/--cookie hoặc AGENT_SECRET_ENCRYPTION_KEY.",
    );
  }

  const signingKey = decryptSealedSecret(sealingKeyHex, sealedSigningKey);
  return signHs256Jwt(signingKey, email, tokenVersion);
}

async function readJsonSafe(resp) {
  const text = await resp.text();
  if (!text) return {};
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

function extractApiError(data, status) {
  if (data && typeof data === "object") {
    return data.detail || data.message || data.error || `HTTP ${status}`;
  }
  return `HTTP ${status}`;
}

function buildAuthHeaders(token, extra = {}) {
  const headers = {
    Accept: "application/json",
    ...extra,
  };
  if (token) {
    headers.Authorization = `Bearer ${token}`;
    headers.Cookie = `${SESSION_COOKIE_NAME}=${token}`;
  }
  return headers;
}

async function loginWithPassword(baseCandidates, email, password) {
  const payloadBuf = Buffer.from(JSON.stringify({ email, password }), "utf8");
  for (const base of baseCandidates) {
    const paths = base.endsWith("/agent")
      ? ["/v1/hooks/web/login"]
      : ["/v1/hooks/web/login", "/api/v1/auth/login"];
    for (const loginPath of paths) {
      const target =
        loginPath.startsWith("/api/") && base.endsWith("/agent")
          ? `${base.slice(0, -"/agent".length)}${loginPath}`
          : `${base}${loginPath}`;
      try {
        const resp = await fetch(target, {
          method: "POST",
          headers: {
            "Content-Type": "application/json; charset=utf-8",
            Accept: "application/json",
          },
          body: payloadBuf,
          signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
        });
        if (resp.status === 404) continue;
        const data = await readJsonSafe(resp);
        if (!resp.ok) {
          throw new Error(`Đăng nhập thất bại (${resp.status}): ${extractApiError(data, resp.status)}`);
        }
        if (typeof data?.token === "string" && data.token.trim()) {
          return data.token.trim();
        }
        const setCookie = resp.headers.get("set-cookie");
        const fromCookie = extractCookieToken(setCookie);
        if (fromCookie) return fromCookie;
      } catch (err) {
        if (err instanceof Error && err.message.startsWith("Đăng nhập thất bại")) {
          throw err;
        }
      }
    }
  }
  throw new Error("Không thể đăng nhập bằng email/mật khẩu tới máy chủ mục tiêu.");
}

async function resolveAuthToken(flags, baseCandidates) {
  const directToken =
    flags.token?.trim() ||
    extractCookieToken(flags.cookie) ||
    process.env.CNB_ADMIN_TOKEN?.trim() ||
    process.env.AGENT_ADMIN_TOKEN?.trim() ||
    extractCookieToken(process.env.CNB_SESSION_COOKIE);

  if (directToken) {
    return directToken;
  }

  const email = flags.email?.trim() || process.env.CNB_ADMIN_EMAIL?.trim();
  const password = flags.password || process.env.CNB_ADMIN_PASSWORD;
  if (email && password) {
    return loginWithPassword(baseCandidates, email, password);
  }

  return mintLocalDockerJwt(flags.pgContainer, flags.agentContainer);
}

async function resolveKnowledgeApiBase(flags, token) {
  const primary = normalizeHttpUrl(flags.baseUrl);
  if (!primary) {
    throw new Error(`--base-url không hợp lệ: ${flags.baseUrl}`);
  }

  const candidates = [];
  if (primary.endsWith("/v1/plugins/knowledge")) {
    candidates.push(primary);
  } else if (primary.endsWith("/agent")) {
    candidates.push(`${primary}/v1/plugins/knowledge`);
  } else {
    candidates.push(`${primary}/v1/plugins/knowledge`);
    candidates.push(`${primary}/agent/v1/plugins/knowledge`);
  }

  if (!flags.baseUrlExplicit) {
    const fallbackApi = `${FALLBACK_PROXY_URL}/v1/plugins/knowledge`;
    if (!candidates.includes(fallbackApi)) {
      candidates.push(fallbackApi);
    }
  }

  let lastError = null;
  for (const apiBase of candidates) {
    try {
      const resp = await fetch(`${apiBase}/status`, {
        method: "GET",
        headers: buildAuthHeaders(token),
        signal: AbortSignal.timeout(15_000),
      });
      if (resp.status === 404) {
        lastError = new Error(`Endpoint không tồn tại tại ${apiBase}/status (404)`);
        continue;
      }
      const data = await readJsonSafe(resp);
      if (resp.ok) {
        return { apiBase, status: data };
      }
      if (resp.status === 401 || resp.status === 403) {
        throw new Error(
          `Xác thực quản trị bị từ chối (${resp.status}): ${extractApiError(data, resp.status)}`,
        );
      }
      lastError = new Error(
        `Lỗi kiểm tra trạng thái (${resp.status}): ${extractApiError(data, resp.status)}`,
      );
    } catch (err) {
      if (err instanceof Error && err.message.startsWith("Xác thực quản trị bị từ chối")) {
        throw err;
      }
      lastError = err;
    }
  }

  throw new Error(
    `Không kết nối được tới Knowledge Admin API (${candidates.join(", ")}): ${lastError?.message || lastError}`,
  );
}

async function apiRequest(apiBase, token, method, routePath, bodyObj = undefined) {
  const headers = buildAuthHeaders(
    token,
    bodyObj !== undefined ? { "Content-Type": "application/json; charset=utf-8" } : {},
  );
  const init = {
    method,
    headers,
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
  };
  if (bodyObj !== undefined) {
    init.body = Buffer.from(JSON.stringify(bodyObj), "utf8");
  }
  const resp = await fetch(`${apiBase}${routePath}`, init);
  const data = await readJsonSafe(resp);
  if (!resp.ok) {
    throw new Error(`${method} ${routePath} thất bại (${resp.status}): ${extractApiError(data, resp.status)}`);
  }
  return data;
}

function unquoteYamlScalar(raw) {
  const trimmed = String(raw ?? "").trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed.replace(/\s+#.*$/, "").trim();
}

function parseYamlOptionalText(raw) {
  if (raw === undefined || raw === null) return null;
  const val = unquoteYamlScalar(raw);
  const lower = val.toLowerCase();
  if (!val || lower === "null" || lower === "none" || lower === "~") {
    return null;
  }
  return val;
}

function parseYamlDate(raw) {
  const text = parseYamlOptionalText(raw);
  if (!text) return null;
  const prefix = text.slice(0, 10);
  return ISO_DATE_RE.test(prefix) ? prefix : null;
}

function parseYamlServices(raw) {
  const text = parseYamlOptionalText(raw);
  if (!text) return [];
  const inner = text.startsWith("[") && text.endsWith("]") ? text.slice(1, -1) : text;
  const out = [];
  for (const part of inner.split(",")) {
    const code = unquoteYamlScalar(part).toUpperCase().replace(/-/g, "_");
    if (SERVICE_CODE_RE.test(code) && !out.includes(code)) {
      out.push(code);
    }
  }
  return out;
}

function parseMarkdownFrontmatter(rawText) {
  const normalized = String(rawText ?? "").replace(/^\uFEFF/, "").replace(/\r\n/g, "\n");
  const match = normalized.match(/^---\n([\s\S]*?)\n---\n?/);
  const fields = new Map();
  let body = normalized;

  if (match) {
    body = normalized.slice(match[0].length);
    for (const line of match[1].split("\n")) {
      const idx = line.indexOf(":");
      if (idx < 0) continue;
      const key = line.slice(0, idx).trim();
      const val = line.slice(idx + 1).trim();
      if (key) {
        fields.set(key, val);
      }
    }
  }

  const headingMatch = body.match(/^#\s+(.+?)\s*#*\s*$/m);
  const headingTitle = headingMatch ? headingMatch[1].trim() : null;

  const audienceRaw = parseYamlOptionalText(fields.get("audience"));
  const statusRaw = parseYamlOptionalText(fields.get("status"));

  return {
    normalizedText: normalized,
    docCode: parseYamlOptionalText(fields.get("doc_id")),
    title: parseYamlOptionalText(fields.get("title")) || headingTitle,
    version: parseYamlOptionalText(fields.get("version")),
    lifecycle: statusRaw && VALID_LIFECYCLES.has(statusRaw) ? statusRaw : "active",
    effectiveFrom: parseYamlDate(fields.get("effective_from")),
    effectiveTo: parseYamlDate(fields.get("effective_to")),
    audience: audienceRaw && VALID_AUDIENCES.has(audienceRaw) ? audienceRaw : null,
    services: parseYamlServices(fields.get("services")),
  };
}

function loadPemaDocuments(kbDir) {
  if (!fs.existsSync(kbDir) || !fs.statSync(kbDir).isDirectory()) {
    throw new Error(`Không tìm thấy thư mục tài liệu KB: ${kbDir}`);
  }

  const entries = fs.readdirSync(kbDir, { withFileTypes: true });
  const docs = [];

  for (const entry of entries) {
    if (!entry.isFile()) continue;
    const match = entry.name.match(DOC_FILE_RE);
    if (!match) continue;
    const docNum = Number.parseInt(match[1], 10);
    const fullPath = path.join(kbDir, entry.name);
    const rawText = fs.readFileSync(fullPath, "utf8");
    const parsed = parseMarkdownFrontmatter(rawText);
    const fallbackAudience = docNum >= 19 ? "staff" : "patient";
    const stem = entry.name.replace(/\.md$/i, "");
    const title = (parsed.title || stem).slice(0, 300);

    docs.push({
      docNum,
      name: entry.name,
      key: entry.name,
      text: parsed.normalizedText,
      size: Buffer.byteLength(parsed.normalizedText, "utf8"),
      docCode: (parsed.docCode || `D${String(docNum).padStart(2, "0")}`).slice(0, 120),
      title,
      audience: parsed.audience || fallbackAudience,
      lifecycle: parsed.lifecycle || "active",
      version: parsed.version ? parsed.version.slice(0, 40) : null,
      effectiveFrom: parsed.effectiveFrom,
      effectiveTo: parsed.effectiveTo,
      services: parsed.services,
    });
  }

  docs.sort((a, b) => a.docNum - b.docNum || a.name.localeCompare(b.name));

  if (docs.length === 0) {
    throw new Error(`Không tìm thấy tệp D01_*.md..D22_*.md nào trong: ${kbDir}`);
  }

  return docs;
}

async function seedServices(apiBase, token) {
  const existing = await apiRequest(apiBase, token, "GET", "/services");
  const byCode = new Map();
  if (Array.isArray(existing)) {
    for (const svc of existing) {
      if (svc && typeof svc.code === "string") {
        byCode.set(svc.code, svc);
      }
    }
  }

  let created = 0;
  let updated = 0;

  for (const svc of PEMA_SERVICES) {
    if (!SERVICE_CODE_RE.test(svc.code)) {
      throw new Error(`Mã dịch vụ không hợp lệ: ${svc.code}`);
    }
    const found = byCode.get(svc.code);
    if (found && typeof found.id === "string") {
      await apiRequest(apiBase, token, "PATCH", `/services/${encodeURIComponent(found.id)}`, {
        name: svc.name,
        aliases: svc.aliases,
        description: svc.description,
        branches: svc.branches,
        enabled: svc.enabled,
      });
      updated += 1;
    } else {
      await apiRequest(apiBase, token, "POST", "/services", {
        code: svc.code,
        name: svc.name,
        aliases: svc.aliases,
        description: svc.description,
        branches: svc.branches,
        enabled: svc.enabled,
      });
      created += 1;
    }
  }

  return { created, updated };
}

async function fetchAllActiveSources(apiBase, token) {
  const items = [];
  let page = 1;
  let summary = null;

  while (page <= 100) {
    const res = await apiRequest(apiBase, token, "GET", `/sources?lifecycle=active&page=${page}`);
    if (page === 1 && res?.summary) {
      summary = res.summary;
    }
    const pageItems = Array.isArray(res?.items) ? res.items : [];
    items.push(...pageItems);
    const total = Number(res?.total ?? items.length);
    const pageSize = Number(res?.page_size ?? 30);
    if (items.length >= total || pageItems.length < pageSize) {
      break;
    }
    page += 1;
  }

  return { items, summary };
}

async function seedDocuments(apiBase, token, docs, { force = false } = {}) {
  const { items: activeBefore } = await fetchAllActiveSources(apiBase, token);
  const activeById = new Map();
  for (const src of activeBefore) {
    if (src && typeof src.id === "string") {
      activeById.set(src.id, src);
    }
  }

  const previewInputs = docs.map((doc) => ({
    key: doc.key,
    name: doc.name,
    kind: "file",
    size: doc.size,
    text: doc.text,
  }));

  const preview = await apiRequest(apiBase, token, "POST", "/sources/preview", {
    inputs: previewInputs,
  });
  const previewId = preview?.preview_id;
  if (typeof previewId !== "string" || !previewId) {
    throw new Error("Phản hồi preview không có preview_id hợp lệ.");
  }

  const previewByKey = new Map();
  if (Array.isArray(preview?.items)) {
    for (const item of preview.items) {
      if (item && typeof item.key === "string") {
        previewByKey.set(item.key, item);
      }
    }
  }

  const confirmItems = [];
  let updatedInPlace = 0;
  let skippedIdentical = 0;

  for (const doc of docs) {
    const pv = previewByKey.get(doc.key);
    if (pv?.error) {
      throw new Error(`Preview thất bại cho ${doc.name}: ${pv.error}`);
    }

    const sameContentId = pv?.same_content_as?.id;
    const activeMatch = sameContentId ? activeById.get(sameContentId) : null;

    if (!force && activeMatch) {
      if (activeMatch.audience !== doc.audience || activeMatch.title !== doc.title) {
        await apiRequest(apiBase, token, "PATCH", `/sources/${encodeURIComponent(activeMatch.id)}`, {
          title: doc.title,
          audience: doc.audience,
        });
        updatedInPlace += 1;
      } else {
        skippedIdentical += 1;
      }
      continue;
    }

    const meta = pv?.meta || {};
    const confirmItem = {
      key: doc.key,
      title: String(meta.title || doc.title).slice(0, 300),
      doc_code: String(meta.doc_code || doc.docCode).slice(0, 120),
      audience: VALID_AUDIENCES.has(meta.audience) ? meta.audience : doc.audience,
      approved: true,
      services: doc.services,
      lifecycle: VALID_LIFECYCLES.has(meta.lifecycle) ? meta.lifecycle : doc.lifecycle,
      note: "Seeded by seed-pema-kb.mjs",
      on_same_code: "version",
    };

    const version = meta.version || doc.version;
    if (version) confirmItem.version = String(version).slice(0, 40);
    const effectiveFrom = meta.effective_from || doc.effectiveFrom;
    if (effectiveFrom) confirmItem.effective_from = effectiveFrom;
    const effectiveTo = meta.effective_to || doc.effectiveTo;
    if (effectiveTo) confirmItem.effective_to = effectiveTo;

    confirmItems.push(confirmItem);
  }

  let createdCount = 0;
  let skippedByServer = 0;

  if (confirmItems.length > 0) {
    const confirmRes = await apiRequest(apiBase, token, "POST", "/sources/confirm", {
      preview_id: previewId,
      items: confirmItems,
    });
    createdCount = Array.isArray(confirmRes?.created) ? confirmRes.created.length : 0;
    skippedByServer = Array.isArray(confirmRes?.skipped) ? confirmRes.skipped.length : 0;
    if (skippedByServer > 0) {
      const reasons = confirmRes.skipped.map((s) => `${s.key}: ${s.reason}`).join("; ");
      throw new Error(`Có ${skippedByServer} tài liệu bị từ chối khi confirm: ${reasons}`);
    }
  }

  return {
    created: createdCount,
    updated: updatedInPlace,
    skipped: skippedIdentical,
  };
}

async function main() {
  const flags = parseArgs(process.argv.slice(2));
  if (flags.help) {
    printHelp();
    return;
  }

  const docs = loadPemaDocuments(flags.dir);

  const baseCandidates = [];
  const primaryNorm = normalizeHttpUrl(flags.baseUrl);
  if (primaryNorm) baseCandidates.push(primaryNorm);
  if (!flags.baseUrlExplicit && !baseCandidates.includes(FALLBACK_PROXY_URL)) {
    baseCandidates.push(FALLBACK_PROXY_URL);
  }

  const token = await resolveAuthToken(flags, baseCandidates);
  const { apiBase } = await resolveKnowledgeApiBase(flags, token);

  const serviceStats = await seedServices(apiBase, token);
  const docStats = await seedDocuments(apiBase, token, docs, { force: flags.force });

  const [allServices, activeAfter, statusAfter] = await Promise.all([
    apiRequest(apiBase, token, "GET", "/services"),
    fetchAllActiveSources(apiBase, token),
    apiRequest(apiBase, token, "GET", "/status"),
  ]);

  const activeSources = activeAfter.items;
  const patientSources = activeSources.filter((s) => s.audience === "patient").length;
  const staffSources = activeSources.filter((s) => s.audience === "staff").length;
  const activeChunks = activeSources.reduce(
    (sum, s) => sum + Number(s.chunk_count ?? s.progress?.chunks ?? 0),
    0,
  );

  writeOut({
    ok: true,
    services: Array.isArray(allServices) ? allServices.length : PEMA_SERVICES.length,
    sources: activeSources.length,
    chunks: activeChunks,
    patient_sources: patientSources,
    staff_sources: staffSources,
    seeded_files: docs.length,
    services_created: serviceStats.created,
    services_updated: serviceStats.updated,
    sources_created: docStats.created,
    sources_updated: docStats.updated,
    sources_skipped: docStats.skipped,
    embedding_connected: Boolean(statusAfter?.embedding_connected),
    embedding_queue: Number(statusAfter?.queue ?? 0),
  });
}

main().catch((err) => {
  writeErr({
    ok: false,
    error: err?.message || String(err),
  });
});
