// Package Z (2026-10-07): channels are always on, so no screen, dialog or mock text may tell the operator to turn
// a channel on or mention a channel flag. Scans the sources of the app and the mock backend (not the tests).
import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const ROOT = fileURLToPath(new URL("../../../../", import.meta.url));
const SCANNED = ["src", "mock"];
const SKIPPED = /\.test\.tsx?$|schema\.d\.ts$|node_modules/;

function sources(dir: string): string[] {
  return readdirSync(`${ROOT}${dir}`, { recursive: true, encoding: "utf8" })
    .map((relative) => `${dir}/${relative.replaceAll("\\", "/")}`)
    .filter((path) => /\.(ts|tsx)$/.test(path) && !SKIPPED.test(path));
}

const FILES = SCANNED.flatMap(sources);

function filesMatching(pattern: RegExp): string[] {
  return FILES.filter((path) => pattern.test(readFileSync(`${ROOT}${path}`, "utf8")));
}

describe("no channel flag text", () => {
  it("scans_the_app_and_the_mock", () => {
    expect(FILES.length).toBeGreaterThan(100);
  });

  it("no_text_asks_to_turn_a_channel_on", () => {
    expect(filesMatching(/Bật kênh/)).toEqual([]);
    expect(filesMatching(/Đang tắt - bấm để bật.*kênh/)).toEqual([]);
  });

  it("the_removed_process_flags_are_not_mentioned_anywhere", () => {
    // The names are built from parts so that this file does not contain them itself.
    const names = ["ZALO_PERSONAL", "EMBEDDING", "LOG_FILE"].map((part) => `PEMA_${part}_ENABLED`);
    expect(filesMatching(new RegExp(names.join("|")))).toEqual([]);
  });

  it("the_qr_dialog_and_the_account_page_do_not_mention_a_channel_switch", () => {
    const qr = readFileSync(`${ROOT}src/components/admin/accounts/qr-login-modal.tsx`, "utf8");
    expect(qr).not.toMatch(/bật kênh|trang Kênh|PEMA_/i);
  });
});
