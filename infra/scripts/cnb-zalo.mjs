#!/usr/bin/env node
/**
 * CNB Zalo Fast CLI (`cnb-zalo`)
 * Portable Node.js ESM CLI for Quick Connect: group discovery, fuzzy Vietnamese name resolution,
 * group chat history reading, one-command sending (text, text-file, @All, attachments with auto CSV UTF-8 BOM),
 * one-time ticket pairing, and the Zalo function catalog / call-by-name (capabilities, call).
 */

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const HOME_CONFIG_DIR = path.join(os.homedir(), ".cnb-zalo");
const LOCAL_SECRETS_FILE = path.join(__dirname, ".secrets", "cnb-quick-connect.json");
const HOME_SECRETS_FILE = path.join(HOME_CONFIG_DIR, "cnb-quick-connect.json");
const CACHE_FILE = path.join(HOME_CONFIG_DIR, "groups-cache.json");

const DEFAULT_LOCAL_URL = "http://127.0.0.1:3010";
const DEFAULT_TIMEOUT_MS = 30_000;
const SEND_TIMEOUT_MS = 60_000;
const MAX_ATTACHMENTS = 5;

function redact(input) {
  return String(input ?? "")
    .replace(/cnb_ch_[A-Za-z0-9_-]+/g, "[REDACTED]")
    .replace(/pak_[A-Za-z0-9_-]+/g, "[REDACTED]");
}

function writeOut(obj) {
  process.stdout.write(redact(JSON.stringify(obj, null, 2)) + "\n");
}

function writeErr(obj, code = 1) {
  process.stderr.write(redact(JSON.stringify(obj, null, 2)) + "\n");
  process.exit(code);
}

function foldText(s) {
  return String(s ?? "")
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[đĐ]/g, "d")
    .toLowerCase()
    .trim();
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

function getConfigPaths() {
  const candidates = [];
  if (process.env.CNB_QC_CONFIG && process.env.CNB_QC_CONFIG.trim()) {
    candidates.push(path.resolve(process.env.CNB_QC_CONFIG.trim()));
  }
  candidates.push(LOCAL_SECRETS_FILE, HOME_SECRETS_FILE);
  return [...new Set(candidates)];
}

function loadConfig({ optional = false } = {}) {
  for (const filePath of getConfigPaths()) {
    if (!fs.existsSync(filePath)) continue;
    try {
      const raw = fs.readFileSync(filePath, "utf8").replace(/^\uFEFF/, "");
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object") {
        return { config: parsed, sourcePath: filePath };
      }
    } catch (err) {
      if (!optional) {
        writeErr({
          ok: false,
          error: `Lỗi đọc file cấu hình Quick Connect: ${err?.message || err}`,
        });
      }
    }
  }
  if (optional) {
    return { config: {}, sourcePath: null };
  }
  writeErr({
    ok: false,
    error: "Chưa tìm thấy cấu hình Quick Connect. Hãy ghép nối bằng lệnh: cnb-zalo pair <code_or_uri>",
  });
}

function requireApiKey(cfg) {
  const apiKey = typeof cfg?.api_key === "string" ? cfg.api_key.trim() : "";
  if (!apiKey) {
    writeErr({
      ok: false,
      error: "Thiếu api_key trong cấu hình Quick Connect. Hãy chạy lệnh pair lại.",
    });
  }
  return apiKey;
}

function buildCandidateUrls(cfg, flagUrl) {
  const rawList = [
    flagUrl,
    cfg?.local_url || DEFAULT_LOCAL_URL,
    cfg?.base_url,
    cfg?.tailscale_magic_url,
  ];
  const seen = new Set();
  const out = [];
  for (const item of rawList) {
    const normalized = normalizeHttpUrl(item);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      out.push(normalized);
    }
  }
  return out;
}

async function fetchWithFailover(urls, pathname, init, timeoutMs = DEFAULT_TIMEOUT_MS) {
  if (urls.length === 0) {
    throw new Error("Không có địa chỉ máy chủ Quick Connect hợp lệ.");
  }
  let lastNetErr = null;
  for (const base of urls) {
    const targetUrl = `${base}${pathname}`;
    try {
      const resp = await fetch(targetUrl, {
        ...init,
        signal: AbortSignal.timeout(timeoutMs),
      });
      return { resp, usedBase: base };
    } catch (err) {
      lastNetErr = err;
    }
  }
  throw new Error(
    `Không kết nối được tới máy chủ CNB Agent (${urls.join(", ")}): ${lastNetErr?.message || lastNetErr}`,
  );
}

async function readJsonResponse(resp) {
  const text = await resp.text();
  if (!text) return {};
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

function extractApiErrorMessage(data, status) {
  if (data && typeof data === "object") {
    return data.detail || data.message || data.error || `HTTP ${status}`;
  }
  return `HTTP ${status}`;
}

function simplifyGroups(groups) {
  if (!Array.isArray(groups)) return [];
  return groups
    .map((g) => ({
      thread_id: String(g?.thread_id ?? g?.id ?? "").trim(),
      name: String(g?.name ?? "").trim(),
      description: String(g?.description ?? g?.report_description ?? "").trim(),
      account_id: String(g?.account_id ?? "").trim(),
    }))
    .filter((g) => g.thread_id.length > 0);
}

function saveGroupsCache(groups) {
  const payload = {
    updated_at: new Date().toISOString(),
    groups: simplifyGroups(groups),
  };
  fs.mkdirSync(path.dirname(CACHE_FILE), { recursive: true });
  fs.writeFileSync(CACHE_FILE, JSON.stringify(payload, null, 2) + "\n", "utf8");
  return payload.groups;
}

function loadGroupsCache() {
  if (!fs.existsSync(CACHE_FILE)) return null;
  try {
    const raw = fs.readFileSync(CACHE_FILE, "utf8").replace(/^\uFEFF/, "");
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed?.groups)) {
      return simplifyGroups(parsed.groups);
    }
  } catch {
    // Ignore corrupted cache and refetch cleanly.
  }
  return null;
}

async function fetchRemoteGroups(cfg, flagUrl, { refresh = false } = {}) {
  const apiKey = requireApiKey(cfg);
  const urls = buildCandidateUrls(cfg, flagUrl);
  const query = refresh ? "?refresh=true" : "?refresh=false";
  const { resp } = await fetchWithFailover(
    urls,
    `/connect/v1/zalo/groups${query}`,
    {
      method: "GET",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        Accept: "application/json",
      },
    },
    DEFAULT_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    const err = new Error(extractApiErrorMessage(data, resp.status));
    err.status = resp.status;
    err.body = data;
    throw err;
  }
  return saveGroupsCache(data.groups || []);
}

function matchGroupFromList(groups, query) {
  const needle = foldText(query);
  if (!needle) return [];
  const exact = groups.filter((g) => foldText(g.name) === needle);
  if (exact.length > 0) return exact;
  return groups.filter((g) => foldText(g.name).includes(needle));
}

async function resolveTarget(cfg, flagUrl, rawTo) {
  const to = String(rawTo ?? "").trim();
  if (!to) {
    writeErr({ ok: false, error: "Thiếu tên nhóm hoặc thread_id (--to)." }, 2);
  }
  if (/^\d{6,}$/.test(to)) {
    const cached = loadGroupsCache() || [];
    const hit = cached.find((g) => g.thread_id === to);
    return {
      thread_id: to,
      group_name: hit?.name || null,
      account_id: hit?.account_id || null,
      matched_by: "id",
    };
  }

  let groups = loadGroupsCache();
  let matches = groups ? matchGroupFromList(groups, to) : [];

  if (!groups || matches.length === 0) {
    groups = await fetchRemoteGroups(cfg, flagUrl, { refresh: true });
    matches = matchGroupFromList(groups, to);
  }

  if (matches.length === 1) {
    const g = matches[0];
    return {
      thread_id: g.thread_id,
      group_name: g.name,
      account_id: g.account_id,
      matched_by: foldText(g.name) === foldText(to) ? "exact_name" : "substring_name",
    };
  }

  if (matches.length === 0) {
    writeErr(
      {
        ok: false,
        error: `Không tìm thấy nhóm nào khớp với '${to}'.`,
        available_groups: groups,
      },
      2,
    );
  }

  writeErr(
    {
      ok: false,
      error: `Có ${matches.length} nhóm cùng khớp với '${to}'. Hãy truyền tên cụ thể hơn hoặc thread_id.`,
      matches,
    },
    2,
  );
}

function parseFlags(argv) {
  const positionals = [];
  const flags = {
    files: [],
    tagAll: false,
    refresh: false,
  };

  const takeValue = (idx, flagName) => {
    const val = argv[idx + 1];
    if (val === undefined) {
      writeErr({ ok: false, error: `Thiếu giá trị cho tham số ${flagName}.` }, 2);
    }
    return val;
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--url") {
      flags.url = takeValue(i, arg);
      i += 1;
    } else if (arg === "--to") {
      flags.to = takeValue(i, arg);
      i += 1;
    } else if (arg === "--text") {
      flags.text = takeValue(i, arg);
      i += 1;
    } else if (arg === "--text-file") {
      flags.textFile = takeValue(i, arg);
      i += 1;
    } else if (arg === "--file") {
      flags.files.push(takeValue(i, arg));
      i += 1;
    } else if (arg === "--account") {
      flags.account = takeValue(i, arg);
      i += 1;
    } else if (arg === "--idem") {
      flags.idem = takeValue(i, arg);
      i += 1;
    } else if (arg === "--limit") {
      flags.limit = takeValue(i, arg);
      i += 1;
    } else if (arg === "--sender") {
      flags.sender = takeValue(i, arg);
      i += 1;
    } else if (arg === "--query") {
      flags.query = takeValue(i, arg);
      i += 1;
    } else if (arg === "--category") {
      flags.category = takeValue(i, arg);
      i += 1;
    } else if (arg === "--kind") {
      flags.kind = takeValue(i, arg);
      i += 1;
    } else if (arg === "--args") {
      flags.args = takeValue(i, arg);
      i += 1;
    } else if (arg === "--args-file") {
      flags.argsFile = takeValue(i, arg);
      i += 1;
    } else if (arg === "--idempotency-key") {
      flags.idempotencyKey = takeValue(i, arg);
      i += 1;
    } else if (arg === "--samples") {
      flags.samples = true;
    } else if (arg === "--tag-all") {
      flags.tagAll = true;
    } else if (arg === "--refresh") {
      flags.refresh = true;
    } else if (arg === "-h" || arg === "--help") {
      flags.help = true;
    } else if (arg.startsWith("--")) {
      writeErr({ ok: false, error: `Tham số không được hỗ trợ: ${arg}` }, 2);
    } else {
      positionals.push(arg);
    }
  }
  return { positionals, flags };
}

function printHelp() {
  process.stdout.write(
    [
      "CNB Zalo Fast CLI (cnb-zalo)",
      "",
      "Lệnh:",
      "  info",
      "  groups [--refresh]",
      "  resolve <tên_nhóm_hoặc_id>",
      "  messages --to <tên_nhóm_hoặc_id> [--limit 50] [--sender <tên>] [--query <từ_khóa>] [--account <id>]",
      "  send --to <tên_hoặc_id> [--text <nội_dung>] [--text-file <path>] [--tag-all] [--file <path> ...] [--account <id>] [--idem <key>]",
      "  pair <code_hoặc_cnbpair_uri> [--url <base_url>]",
      "  capabilities [--category <nhóm>] [--kind read|write|send] [--query <từ_khóa>] [--samples]",
      "  call <tên_hàm> [--args '<mảng_JSON>' | --args-file <tệp.json>] [--account <id>] [--idempotency-key <k>]",
      "",
      "Tùy chọn chung:",
      "  --url <base_url>   Ghi đè URL máy chủ CNB Agent",
      "",
    ].join("\n"),
  );
}

function buildAttachment(filePath) {
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved)) {
    writeErr({ ok: false, error: `Không tìm thấy file đính kèm: ${resolved}` }, 2);
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    writeErr({ ok: false, error: `Đường dẫn không phải là file: ${resolved}` }, 2);
  }
  let buf = fs.readFileSync(resolved);
  const filename = path.basename(resolved);
  if (filename.toLowerCase().endsWith(".csv")) {
    const hasBom = buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf;
    if (!hasBom) {
      buf = Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), buf]);
    }
  }
  return {
    filename,
    content_base64: buf.toString("base64"),
  };
}

function extractPairUrl(rawCodeOrUri) {
  const trimmed = String(rawCodeOrUri ?? "").trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    const urlParam = parsed.searchParams.get("url");
    return normalizeHttpUrl(urlParam);
  } catch {
    return null;
  }
}

function writeSecretsTargets(configObj) {
  const target =
    process.env.CNB_QC_CONFIG && process.env.CNB_QC_CONFIG.trim()
      ? path.resolve(process.env.CNB_QC_CONFIG.trim())
      : HOME_SECRETS_FILE;
  const content = JSON.stringify(configObj, null, 2) + "\n";
  fs.mkdirSync(path.dirname(target), { recursive: true, mode: 0o700 });
  fs.writeFileSync(target, content, { encoding: "utf8", mode: 0o600 });
  try {
    fs.chmodSync(target, 0o600);
  } catch {
    // Windows ACL controls permissions via user profile folder.
  }
}

async function cmdInfo(flags, t0) {
  const { config } = loadConfig();
  const apiKey = requireApiKey(config);
  const urls = buildCandidateUrls(config, flags.url);
  const { resp } = await fetchWithFailover(
    urls,
    "/connect/v1/info",
    {
      method: "GET",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        Accept: "application/json",
      },
    },
    DEFAULT_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      elapsed_ms: Date.now() - t0,
    });
  }
  writeOut({
    ok: true,
    channel_id: data.channel_id,
    name: data.name,
    mode: data.mode,
    paused: data.paused,
    allow_tag_all: data.allow_tag_all,
    daily_remaining: data.daily_remaining,
    daily_quota: data.daily_quota,
    rate_per_minute: data.rate_per_minute,
    elapsed_ms: Date.now() - t0,
  });
}

async function cmdGroups(flags, t0) {
  const { config } = loadConfig();
  const groups = await fetchRemoteGroups(config, flags.url, { refresh: flags.refresh });
  writeOut({
    ok: true,
    count: groups.length,
    groups,
    elapsed_ms: Date.now() - t0,
  });
}

async function cmdResolve(positionals, flags, t0) {
  const targetArg = flags.to || positionals[0];
  const { config } = loadConfig();
  const resolved = await resolveTarget(config, flags.url, targetArg);
  writeOut({
    ok: true,
    ...resolved,
    elapsed_ms: Date.now() - t0,
  });
}

async function cmdMessages(positionals, flags, t0) {
  const { config } = loadConfig();
  const apiKey = requireApiKey(config);
  const resolved = await resolveTarget(config, flags.url, flags.to || positionals[0]);

  let limit = 50;
  if (flags.limit !== undefined) {
    const parsedLimit = Number.parseInt(String(flags.limit), 10);
    if (!Number.isFinite(parsedLimit) || parsedLimit < 1) {
      writeErr({ ok: false, error: "--limit phải là số nguyên dương (1..200)." }, 2);
    }
    limit = Math.min(200, parsedLimit);
  }

  const params = new URLSearchParams();
  params.set("thread_id", resolved.thread_id);
  params.set("limit", String(limit));
  if (flags.sender && flags.sender.trim()) {
    params.set("sender", flags.sender.trim());
  }
  if (flags.query && flags.query.trim()) {
    params.set("query", flags.query.trim());
  }
  const accountId =
    flags.account && flags.account.trim() ? flags.account.trim() : resolved.account_id;
  if (accountId) {
    params.set("account_id", accountId);
  }

  const urls = buildCandidateUrls(config, flags.url);
  const { resp } = await fetchWithFailover(
    urls,
    `/connect/v1/zalo/messages?${params.toString()}`,
    {
      method: "GET",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        Accept: "application/json",
      },
    },
    DEFAULT_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      thread_id: resolved.thread_id,
      elapsed_ms: Date.now() - t0,
    });
  }

  const messages = Array.isArray(data.messages) ? data.messages : [];
  writeOut({
    ok: true,
    group_name: data.group_name ?? resolved.group_name,
    thread_id: data.thread_id ?? resolved.thread_id,
    account_id: data.account_id ?? accountId ?? null,
    total_returned: data.total ?? messages.length,
    messages,
    elapsed_ms: Date.now() - t0,
  });
}

async function cmdSend(flags, t0) {
  const { config } = loadConfig();
  const apiKey = requireApiKey(config);

  if (flags.files.length > MAX_ATTACHMENTS) {
    writeErr(
      { ok: false, error: `Chỉ được đính kèm tối đa ${MAX_ATTACHMENTS} file mỗi lần gửi.` },
      2,
    );
  }

  const textParts = [];
  if (typeof flags.text === "string" && flags.text.length > 0) {
    textParts.push(flags.text);
  }
  if (typeof flags.textFile === "string" && flags.textFile.trim()) {
    const tfPath = path.resolve(flags.textFile.trim());
    if (!fs.existsSync(tfPath)) {
      writeErr({ ok: false, error: `Không tìm thấy file nội dung (--text-file): ${tfPath}` }, 2);
    }
    const fileText = fs.readFileSync(tfPath, "utf8").replace(/^\uFEFF/, "");
    if (fileText.length > 0) {
      textParts.push(fileText);
    }
  }
  const text = textParts.join("\n");
  const attachments = flags.files.map(buildAttachment);

  if (!text.trim() && attachments.length === 0) {
    writeErr(
      { ok: false, error: "Cần truyền --text, --text-file hoặc ít nhất một --file đính kèm." },
      2,
    );
  }

  const resolved = await resolveTarget(config, flags.url, flags.to);
  const idemKey =
    (typeof flags.idem === "string" && flags.idem.trim()) ||
    `cli-${Date.now()}-${crypto.randomUUID().slice(0, 8)}`;

  const payload = {
    thread_id: resolved.thread_id,
    text,
    tag_all: Boolean(flags.tagAll),
    ...(flags.account && flags.account.trim() ? { account_id: flags.account.trim() } : {}),
    ...(attachments.length > 0 ? { attachments } : {}),
  };

  const urls = buildCandidateUrls(config, flags.url);
  const { resp } = await fetchWithFailover(
    urls,
    "/connect/v1/zalo/send",
    {
      method: "POST",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        "Idempotency-Key": idemKey,
        "Content-Type": "application/json; charset=utf-8",
        Accept: "application/json",
      },
      body: Buffer.from(JSON.stringify(payload), "utf8"),
    },
    SEND_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      thread_id: resolved.thread_id,
      elapsed_ms: Date.now() - t0,
    });
  }

  writeOut({
    ok: Boolean(data.ok ?? true),
    deduplicated: Boolean(data.deduplicated),
    group_name: data.group_name ?? resolved.group_name,
    thread_id: data.thread_id ?? resolved.thread_id,
    account_id: data.account_id ?? resolved.account_id,
    channel: data.channel ?? null,
    tag_all: Boolean(data.tag_all ?? flags.tagAll),
    delivery_id: data.delivery_id ?? null,
    msg_id: data.msg_id ?? null,
    sent_parts: data.sent_parts ?? null,
    attachments_sent: data.attachments_sent ?? [],
    elapsed_ms: Date.now() - t0,
  });
}

async function cmdPair(positionals, flags, t0) {
  const codeOrUri = positionals[0];
  if (!codeOrUri || !codeOrUri.trim()) {
    writeErr({ ok: false, error: "Thiếu mã ghép nối hoặc URI cnbpair://..." }, 2);
  }

  const { config: oldCfg } = loadConfig({ optional: true });
  const uriUrl = extractPairUrl(codeOrUri);
  const candidateSeed = [
    flags.url,
    uriUrl,
    oldCfg?.local_url || DEFAULT_LOCAL_URL,
    oldCfg?.base_url,
    oldCfg?.tailscale_magic_url,
  ];
  const seen = new Set();
  const urls = [];
  for (const item of candidateSeed) {
    const norm = normalizeHttpUrl(item);
    if (norm && !seen.has(norm)) {
      seen.add(norm);
      urls.push(norm);
    }
  }

  const { resp, usedBase } = await fetchWithFailover(
    urls,
    "/connect/v1/pair/claim",
    {
      method: "POST",
      headers: {
        "Content-Type": "application/json; charset=utf-8",
        Accept: "application/json",
      },
      body: Buffer.from(
        JSON.stringify({
          code: codeOrUri.trim(),
          client_info: "CNB-Zalo-FastCLI",
        }),
        "utf8",
      ),
    },
    DEFAULT_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      elapsed_ms: Date.now() - t0,
    });
  }

  const magicUrl = normalizeHttpUrl(oldCfg?.tailscale_magic_url);
  const nextConfig = {
    base_url: uriUrl || normalizeHttpUrl(flags.url) || usedBase,
    local_url: normalizeHttpUrl(oldCfg?.local_url) || DEFAULT_LOCAL_URL,
    ...(magicUrl ? { tailscale_magic_url: magicUrl } : {}),
    channel_id: data.channel_id,
    name: data.name,
    api_key: data.api_key,
    mode: data.mode,
    all_report_groups: data.all_report_groups,
    allowed_group_ids: data.allowed_group_ids,
    allow_tag_all: data.allow_tag_all,
    rate_per_minute: data.rate_per_minute,
    daily_quota: data.daily_quota,
    expires_at: data.expires_at ?? null,
    endpoints: data.endpoints ?? {
      info: "/connect/v1/info",
      groups: "/connect/v1/zalo/groups",
      messages: "/connect/v1/zalo/messages",
      send: "/connect/v1/zalo/send",
      chat: "/connect/v1/chat",
      capabilities: "/connect/v1/zalo/capabilities",
      call: "/connect/v1/zalo/call",
    },
    claimed_at: new Date().toISOString(),
  };
  writeSecretsTargets(nextConfig);

  let refreshedCount = null;
  try {
    const groups = await fetchRemoteGroups(nextConfig, flags.url, { refresh: true });
    refreshedCount = groups.length;
  } catch {
    // Non-fatal: pairing succeeded even if Zalo groups aren't synced yet.
  }

  writeOut({
    ok: true,
    channel_id: nextConfig.channel_id,
    name: nextConfig.name,
    mode: nextConfig.mode,
    allow_tag_all: nextConfig.allow_tag_all,
    daily_quota: nextConfig.daily_quota,
    rate_per_minute: nextConfig.rate_per_minute,
    groups_cached: refreshedCount,
    elapsed_ms: Date.now() - t0,
  });
}

const ACTION_KINDS = ["read", "write", "send"];

async function cmdCapabilities(flags, t0) {
  // CLI checks --kind only to fail early; the server checks again.
  const kind = typeof flags.kind === "string" ? flags.kind.trim().toLowerCase() : "";
  if (kind && !ACTION_KINDS.includes(kind)) {
    writeErr({ ok: false, error: "--kind phải là read, write hoặc send." }, 2);
  }
  const { config } = loadConfig();
  const apiKey = requireApiKey(config);

  const params = new URLSearchParams();
  if (flags.category && flags.category.trim()) params.set("category", flags.category.trim());
  if (kind) params.set("kind", kind);
  if (flags.query && flags.query.trim()) params.set("query", flags.query.trim());
  if (flags.samples) params.set("include_samples", "true");
  const qs = params.toString();

  const urls = buildCandidateUrls(config, flags.url);
  const { resp } = await fetchWithFailover(
    urls,
    `/connect/v1/zalo/capabilities${qs ? `?${qs}` : ""}`,
    {
      method: "GET",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        Accept: "application/json",
      },
    },
    DEFAULT_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      elapsed_ms: Date.now() - t0,
    });
  }
  writeOut({ ...data, elapsed_ms: Date.now() - t0 });
}

function readCallArgs(flags) {
  if (flags.args !== undefined && flags.argsFile !== undefined) {
    writeErr({ ok: false, error: "Chỉ dùng một trong hai: --args hoặc --args-file." }, 2);
  }
  let raw = null;
  let source = "--args";
  if (flags.argsFile !== undefined) {
    source = "--args-file";
    const p = path.resolve(String(flags.argsFile).trim());
    if (!fs.existsSync(p)) {
      writeErr({ ok: false, error: `Không tìm thấy tệp tham số (--args-file): ${p}` }, 2);
    }
    raw = fs.readFileSync(p, "utf8").replace(/^\uFEFF/, "");
  } else if (flags.args !== undefined) {
    raw = String(flags.args);
  }
  if (raw === null) return [];
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    writeErr({ ok: false, error: `${source} không phải JSON hợp lệ: ${err?.message || err}` }, 2);
  }
  if (!Array.isArray(parsed)) {
    writeErr({ ok: false, error: `${source} phải là mảng JSON, ví dụ '["123", 20]'.` }, 2);
  }
  return parsed;
}

async function cmdCall(positionals, flags, t0) {
  const action = String(positionals[0] ?? "").trim();
  if (!action) {
    writeErr(
      { ok: false, error: "Thiếu tên hàm Zalo. Dùng 'cnb-zalo capabilities' để tra tên đúng." },
      2,
    );
  }
  const args = readCallArgs(flags);
  const { config } = loadConfig();
  const apiKey = requireApiKey(config);
  const idemKey =
    (typeof flags.idempotencyKey === "string" && flags.idempotencyKey.trim()) ||
    crypto.randomUUID();
  const accountId = flags.account && flags.account.trim() ? flags.account.trim() : null;

  const payload = {
    action,
    args,
    ...(accountId ? { account_id: accountId } : {}),
    idempotency_key: idemKey,
  };

  const urls = buildCandidateUrls(config, flags.url);
  const { resp } = await fetchWithFailover(
    urls,
    "/connect/v1/zalo/call",
    {
      method: "POST",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        "Idempotency-Key": idemKey,
        "Content-Type": "application/json; charset=utf-8",
        Accept: "application/json",
      },
      body: Buffer.from(JSON.stringify(payload), "utf8"),
    },
    SEND_TIMEOUT_MS,
  );
  const data = await readJsonResponse(resp);
  if (!resp.ok) {
    writeErr({
      ok: false,
      status: resp.status,
      error: extractApiErrorMessage(data, resp.status),
      action,
      elapsed_ms: Date.now() - t0,
    });
  }
  writeOut({ ...data, idempotency_key: idemKey, elapsed_ms: Date.now() - t0 });
}

async function main() {
  const t0 = Date.now();
  const argv = process.argv.slice(2);
  if (argv.length === 0 || argv[0] === "-h" || argv[0] === "--help" || argv[0] === "help") {
    printHelp();
    return;
  }
  const subcommand = argv[0];
  const { positionals, flags } = parseFlags(argv.slice(1));
  if (flags.help) {
    printHelp();
    return;
  }

  try {
    if (subcommand === "info") {
      await cmdInfo(flags, t0);
    } else if (subcommand === "groups") {
      await cmdGroups(flags, t0);
    } else if (subcommand === "resolve") {
      await cmdResolve(positionals, flags, t0);
    } else if (subcommand === "messages" || subcommand === "history") {
      await cmdMessages(positionals, flags, t0);
    } else if (subcommand === "send") {
      await cmdSend(flags, t0);
    } else if (subcommand === "pair") {
      await cmdPair(positionals, flags, t0);
    } else if (subcommand === "capabilities") {
      await cmdCapabilities(flags, t0);
    } else if (subcommand === "call") {
      await cmdCall(positionals, flags, t0);
    } else {
      writeErr({ ok: false, error: `Lệnh không hợp lệ: ${subcommand}` }, 2);
    }
  } catch (err) {
    writeErr({
      ok: false,
      status: err?.status ?? null,
      error: err?.message || String(err),
      elapsed_ms: Date.now() - t0,
    });
  }
}

main();
