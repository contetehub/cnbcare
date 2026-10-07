import { describe, expect, it } from "vitest";

import type { Schemas } from "@/lib/api";

import { GHI_CHU_MAC_DINH_2026_10_07, POLICY_ROWS } from "./policy-text";

// The 2026-10-07 defaults (package Z): direct send, no identity requirement; red flags, PII masking, media
// hand-off stay. `pema_contracts.policy.PATIENT_CHANNEL_PROFILE` is the source.
const PATIENT_CHANNEL: Schemas["PolicyProfile"] = {
  key: "patient_channel",
  outbound_mode: "direct",
  scheduled_jobs: "message_from_template_only",
  memory_write: "staff_only",
  disabled_tool_keys: ["web_search", "read_image"],
  inbound_media: "flag_and_hand_off",
  red_flag_check: true,
  pii_mask: "required",
  proactive_cap_scope: "patient_account",
  marketing_opt_out_blocks_marketing: true,
  birthday_auto_send: false,
  require_identity_verification: false,
};

const REVIEW_ON: Schemas["PolicyProfile"] = {
  ...PATIENT_CHANNEL,
  outbound_mode: "review",
  require_identity_verification: true,
};

const row = (key: string) => POLICY_ROWS.find((r) => r.key === key);

describe("policy profile wording", () => {
  it("the_default_patient_channel_says_it_sends_directly", () => {
    expect(row("outbound")?.text(PATIENT_CHANNEL)).toBe("Gửi thẳng cho khách");
  });

  it("review_mode_still_says_a_person_approves_before_sending_for_when_it_is_switched_back_on", () => {
    expect(row("outbound")?.text(REVIEW_ON)).toContain("duyệt");
  });

  it("identity_is_not_required_to_be_answered_but_patient_facts_need_a_verified_link", () => {
    const text = row("identity")?.text(PATIENT_CHANNEL) ?? "";
    expect(text).toContain("Không bắt buộc");
    expect(text).toContain("liên kết đã xác nhận");
  });

  it("identity_required_keeps_the_old_wording", () => {
    expect(row("identity")?.text(REVIEW_ON)).toBe(
      "Bắt buộc trước khi nhắc tên, lịch hẹn hay thuốc",
    );
  });

  it("the_staff_assistant_without_identity_check_says_not_needed", () => {
    const staff = { ...PATIENT_CHANNEL, key: "staff_assistant" as const };
    expect(row("identity")?.text(staff)).toBe("Không cần");
  });

  it("the_safety_that_stays_is_still_in_the_default_profile_text", () => {
    expect(row("redflag")?.text(PATIENT_CHANNEL)).toContain("Chuyển bác sĩ");
    expect(row("pii")?.text(PATIENT_CHANNEL)).toContain("Bắt buộc che");
    expect(row("media")?.text(PATIENT_CHANNEL)).toContain("chuyển nhân viên");
  });

  it("the_note_under_the_table_names_the_2026_10_07_defaults_and_what_stays", () => {
    expect(GHI_CHU_MAC_DINH_2026_10_07).toContain("gửi thẳng");
    expect(GHI_CHU_MAC_DINH_2026_10_07).toContain("tạm tắt");
    expect(GHI_CHU_MAC_DINH_2026_10_07).toContain("cờ đỏ");
    expect(GHI_CHU_MAC_DINH_2026_10_07).toContain("che thông tin cá nhân");
    expect(GHI_CHU_MAC_DINH_2026_10_07).toContain("liên kết danh tính đã xác nhận");
  });

  it("disabled_tools_are_counted", () => {
    expect(row("tools")?.text(PATIENT_CHANNEL)).toBe("Tắt (2 công cụ)");
  });

  it("the_birthday_is_never_sent_automatically_when_the_flag_is_off", () => {
    expect(row("birthday")?.text(PATIENT_CHANNEL)).toContain("Không tự gửi");
  });

  it("a_profile_without_red_flag_check_says_not_applicable", () => {
    expect(row("redflag")?.text({ ...PATIENT_CHANNEL, red_flag_check: false })).toBe(
      "Không áp dụng",
    );
  });

  it("every_field_of_the_table_has_a_row", () => {
    expect(POLICY_ROWS.map((r) => r.key)).toEqual([
      "outbound",
      "scheduled",
      "memory",
      "media",
      "tools",
      "redflag",
      "pii",
      "cap",
      "optout",
      "birthday",
      "identity",
    ]);
  });
});
