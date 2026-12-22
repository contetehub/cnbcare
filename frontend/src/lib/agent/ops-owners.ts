// Danh sách chủ ra lệnh qua Zalo (`/v1/plugins/connectors/ops-owners`, đi qua `/agent/...`): tin nhắn riêng tới một
// kênh connector từ mã người dùng có trong danh sách thì do Điều hành phục vụ (kênh `ops-<kênh gốc>`). Trống = tắt.
// Cùng tiền tố với các route quản trị connector khác (`connector_admin_routes`, trang Connectors dùng `/v1/plugins/connectors`).
import { agentApi } from "@/lib/agent/api";

export const OPS_OWNERS_PATH = "/v1/plugins/connectors/ops-owners";

/** Giới hạn máy chủ kiểm (trả 422 `{detail}` khi sai); trình duyệt kiểm trước cho người dùng sửa ngay. */
export const OPS_OWNERS_MAX_ROWS = 20;
export const OPS_OWNER_USER_ID_MAX = 128;
export const OPS_OWNER_LABEL_MAX = 60;

export interface OpsOwner {
  /** Kênh gốc của connector, ví dụ `zalo-123`. */
  channel: string;
  /** Mã người dùng Zalo của chủ trên kênh đó. */
  user_id: string;
  label: string;
}

export interface OpsOwnerChannel {
  name: string;
  connector: string;
  listening: boolean;
}

export interface OpsOwnersState {
  owners: OpsOwner[];
  channels: OpsOwnerChannel[];
}

export function getOpsOwners(): Promise<OpsOwnersState> {
  return agentApi.get<OpsOwnersState>(OPS_OWNERS_PATH);
}

/** Thay toàn bộ danh sách. */
export function putOpsOwners(owners: OpsOwner[]): Promise<{ owners: OpsOwner[] }> {
  return agentApi.put<{ owners: OpsOwner[] }>(OPS_OWNERS_PATH, { owners });
}

/** Số ký tự như máy chủ đếm (`chars().count()` của Rust), không phải số đơn vị UTF-16. */
export function charCount(text: string): number {
  return Array.from(text).length;
}

/** Lỗi đầu tiên của danh sách theo đúng các giới hạn máy chủ kiểm; `null` khi hợp lệ. */
export function opsOwnersProblem(owners: OpsOwner[]): string | null {
  if (owners.length > OPS_OWNERS_MAX_ROWS) {
    return `Tối đa ${OPS_OWNERS_MAX_ROWS} dòng.`;
  }
  const seen = new Set<string>();
  for (const [index, owner] of owners.entries()) {
    const row = `Dòng ${index + 1}`;
    if (!owner.channel) return `${row}: chưa chọn kênh.`;
    const userId = owner.user_id.trim();
    if (!userId) return `${row}: mã người dùng Zalo không được để trống.`;
    if (charCount(userId) > OPS_OWNER_USER_ID_MAX) {
      return `${row}: mã người dùng Zalo tối đa ${OPS_OWNER_USER_ID_MAX} ký tự.`;
    }
    if (charCount(owner.label.trim()) > OPS_OWNER_LABEL_MAX) {
      return `${row}: ghi chú tối đa ${OPS_OWNER_LABEL_MAX} ký tự.`;
    }
    const key = `${owner.channel}\u0000${userId}`;
    if (seen.has(key)) return `${row}: trùng kênh và mã người dùng với một dòng phía trên.`;
    seen.add(key);
  }
  return null;
}
