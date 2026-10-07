// @vitest-environment jsdom
// Package Z1 (2026-10-07): the channel switchboard has no "Bật kênh" switch. It says "Kênh luôn bật. Bảng quản
// lý kênh sẽ có sau.", the OA card says "Chưa kết nối OA", a save never sends `enabled`, and the caps, windows,
// gaps and the emergency switch are still there. Against a fake of the admin channels API (no network).
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider, type Permission } from "@/lib/session/session-context";

import {
  ChannelSettingsPanel,
  DONG_KENH_LUON_BAT,
  NHAN_OA_CHUA_KET_NOI,
  bridgeBadge,
} from "./channel-settings-panel";

const api = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));

vi.mock("@/lib/api/client", () => {
  class ApiError extends Error {
    constructor(
      public status: number,
      message: string,
      public code?: string,
    ) {
      super(message);
    }
  }
  return {
    ApiError,
    errorMessage: (e: unknown) => (e instanceof Error ? e.message : "Lỗi"),
    unwrap: (promise: Promise<unknown>) => promise,
    http: {
      GET: (...args: unknown[]) => api.get(...args),
      PUT: (...args: unknown[]) => api.put(...args),
      POST: (...args: unknown[]) => api.post(...args),
    },
  };
});

type Channel = Parameters<typeof bridgeBadge>[0];

function channel(over: Partial<Channel> & Pick<Channel, "channel">): Channel {
  return {
    enabled: true,
    kill_switch_on: false,
    daily_cap: 10,
    min_gap_seconds: 20,
    max_gap_seconds: 90,
    send_window_start: "08:00",
    send_window_end: "20:00",
    proactive_sent_today: 3,
    requires_friend: false,
    bridge_state: null,
    version: 1,
    ...over,
  };
}

const BOT = channel({ channel: "zalo_bot" });
const PERSONAL = channel({
  channel: "zalo_personal",
  requires_friend: true,
  bridge_state: "awaiting_qr",
});
const OA = channel({
  channel: "zalo_oa",
  daily_cap: null,
  send_window_start: null,
  send_window_end: null,
  bridge_state: "not_configured",
});

function renderPanel(permissions: Permission[] = ["admin.channels", "admin.kill_switch"]) {
  return render(
    <SessionProvider
      user={{
        id: "00000000-0000-4000-8000-000000000001",
        clinic_id: "clinic",
        clinic_name: "Phòng khám Pema (dữ liệu mẫu)",
        display_name: "Nguyễn Thanh Hà",
        role: "owner",
      }}
      permissions={permissions}
      onLoggedOut={() => undefined}
    >
      <ChannelSettingsPanel />
    </SessionProvider>,
  );
}

beforeEach(() => {
  api.get.mockReset().mockResolvedValue([BOT, PERSONAL, OA]);
  api.put
    .mockReset()
    .mockImplementation((_path: string, init: { body: object }) =>
      Promise.resolve({ ...BOT, ...init.body, version: 2 }),
    );
  api.post.mockReset();
});

afterEach(() => cleanup());

describe("channel switchboard (package Z1)", () => {
  it("says_channels_are_always_on_and_has_no_enable_switch", async () => {
    renderPanel();
    expect(await screen.findByText(DONG_KENH_LUON_BAT)).toBeTruthy();
    expect(DONG_KENH_LUON_BAT).toBe("Kênh luôn bật. Bảng quản lý kênh sẽ có sau.");
    expect(screen.queryAllByRole("switch")).toHaveLength(0);
    expect(screen.queryByLabelText(/Bật kênh/)).toBeNull();
    expect(document.body.textContent).not.toMatch(/Bật kênh|bật\/tắt/);
  });

  it("the_oa_card_says_it_is_not_connected_instead_of_a_bridge_state", async () => {
    renderPanel();
    const oa = await screen.findByRole("region", { name: "Zalo OA" });
    expect(within(oa).getByText(NHAN_OA_CHUA_KET_NOI)).toBeTruthy();
    expect(within(oa).getByText("Chưa hỗ trợ")).toBeTruthy();
    expect(within(oa).queryByText("Bridge chưa cấu hình")).toBeNull();
  });

  it("caps_windows_gaps_and_the_emergency_switch_are_still_there", async () => {
    renderPanel();
    const personal = await screen.findByRole("region", { name: "Tài khoản cá nhân" });
    expect(within(personal).getByLabelText(/Trần tin chủ động mỗi ngày/)).toBeTruthy();
    expect(within(personal).getByLabelText(/Cách nhau tối thiểu/)).toBeTruthy();
    expect(within(personal).getByLabelText(/Cách nhau tối đa/)).toBeTruthy();
    expect(within(personal).getByLabelText("Khung giờ gửi: từ")).toBeTruthy();
    expect(within(personal).getByLabelText("Khung giờ gửi: đến")).toBeTruthy();
    expect(within(personal).getByText("Bridge chờ quét QR")).toBeTruthy();
    expect(within(personal).getByRole("button", { name: "Bật công tắc khẩn" })).toBeTruthy();
  });

  it("a_save_sends_the_edited_field_and_never_sends_enabled", async () => {
    const user = userEvent.setup();
    renderPanel();
    const bot = await screen.findByRole("region", { name: "Tài khoản bot chính thức" });
    const cap = within(bot).getByLabelText(/Trần tin chủ động mỗi ngày/);
    await user.clear(cap);
    await user.type(cap, "7");
    await user.click(within(bot).getByRole("button", { name: "Lưu cấu hình" }));
    await waitFor(() => expect(api.put).toHaveBeenCalledTimes(1));
    const init = api.put.mock.calls[0]?.[1] as { body: Record<string, unknown> };
    expect(init.body).toEqual({ version: 1, daily_cap: 7 });
    expect("enabled" in init.body).toBe(false);
  });

  it("the_emergency_switch_is_hidden_without_the_kill_switch_permission", async () => {
    renderPanel(["admin.channels"]);
    await screen.findByText(DONG_KENH_LUON_BAT);
    expect(screen.queryByRole("button", { name: "Bật công tắc khẩn" })).toBeNull();
  });

  it("without_admin_channels_nothing_is_requested_or_shown", () => {
    renderPanel([]);
    expect(screen.queryByText(DONG_KENH_LUON_BAT)).toBeNull();
    expect(api.get).not.toHaveBeenCalled();
  });
});

describe("bridgeBadge", () => {
  it("oa_is_always_not_connected_whatever_the_bridge_state", () => {
    expect(bridgeBadge({ ...OA, bridge_state: "connected" })?.text).toBe(NHAN_OA_CHUA_KET_NOI);
  });

  it("bot_without_a_bridge_state_has_no_badge", () => {
    expect(bridgeBadge(BOT)).toBeNull();
  });

  it("personal_keeps_its_bridge_state_text", () => {
    expect(bridgeBadge(PERSONAL)?.text).toBe("Bridge chờ quét QR");
  });
});
