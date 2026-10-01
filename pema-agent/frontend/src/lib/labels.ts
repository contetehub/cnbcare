import type {
  AiFlow,
  BridgeState,
  ChannelKind,
  ConversationStatus,
  CrmChannel,
  CrmOutcome,
  Message,
  ReviewKind,
  ReviewStatus,
  RiskLevel,
  Role,
  RuleSendMode,
  TaskPriority,
  TaskStatus,
} from "./api";

/** Vietnamese UI labels for BE enum codes. Codes stay English; only display text lives here. */

export const ROLE_LABEL: Record<Role, string> = {
  owner: "Chủ phòng khám",
  manager: "Quản lý",
  doctor: "Bác sĩ",
  cs_staff: "Chăm sóc khách hàng",
  reception: "Lễ tân",
  patient: "Người bệnh",
};

export const TASK_STATUS_LABEL: Record<TaskStatus, string> = {
  open: "Chưa làm",
  rescheduled: "Hẹn lại",
  resolved: "Đã làm",
  superseded: "Đã thay thế",
};

export const PRIORITY_LABEL: Record<TaskPriority, string> = {
  high: "Ưu tiên cao",
  normal: "Bình thường",
  low: "Thấp",
};

export const CRM_CHANNEL_LABEL: Record<CrmChannel, string> = {
  call: "Gọi điện",
  zalo: "Zalo",
  sms: "SMS",
  internal_note: "Ghi chú nội bộ",
};

/** Same ten outcomes as the clinic web CRM (crm-automation.js). */
export const OUTCOME_LABEL: Record<CrmOutcome, string> = {
  unanswered: "Không nghe máy",
  callback: "Gọi lại sau",
  no_need: "Đã liên hệ, chưa có nhu cầu",
  busy: "Đang bận, hẹn gọi lại",
  booked: "Đồng ý đặt lịch",
  doctor: "Muốn bác sĩ tư vấn",
  reaction: "Có phản hồi sau điều trị",
  complaint: "Khiếu nại",
  optout: "Không muốn nhận CSKH",
  invalid: "Sai số / không liên hệ được",
};

export const OUTCOMES_NEEDING_CALLBACK: readonly CrmOutcome[] = ["unanswered", "callback", "busy"];

export const CONVERSATION_STATUS_LABEL: Record<ConversationStatus, string> = {
  open: "Đang mở",
  pending_review: "Chờ duyệt",
  handoff: "Chuyển nhân viên",
  closed: "Đã đóng",
};

export const CHANNEL_KIND_LABEL: Record<ChannelKind, string> = {
  zalo_bot: "Zalo Bot",
  zalo_personal: "Zalo cá nhân",
  zalo_oa: "Zalo OA",
};

export const REVIEW_KIND_LABEL: Record<ReviewKind, string> = {
  reply_draft: "Nháp trả lời",
  followup_draft: "Nháp tin chăm sóc",
  intake_summary: "Tóm tắt hỏi bệnh",
  triage_alert: "Cảnh báo triage",
};

export const REVIEW_STATUS_LABEL: Record<ReviewStatus, string> = {
  pending: "Chờ duyệt",
  approved: "Đã duyệt",
  rejected: "Đã từ chối",
  escalated: "Đã chuyển bác sĩ",
  expired: "Hết hạn",
};

export const RISK_LABEL: Record<RiskLevel, string> = {
  normal: "Bình thường",
  attention: "Cần chú ý",
  red_flag: "Dấu hiệu nguy hiểm",
};

export const FLOW_LABEL: Record<AiFlow, string> = {
  intake: "Hỏi bệnh",
  followup: "Chăm sóc sau điều trị",
  triage: "Phân loại triệu chứng",
};

export const SEND_MODE_LABEL: Record<RuleSendMode, string> = {
  staff_task: "Việc cho nhân viên",
  auto_reminder: "Nhắc tự động",
  draft_for_review: "Nháp chờ duyệt",
};

export const BRIDGE_STATE_LABEL: Record<BridgeState, string> = {
  not_configured: "Chưa cấu hình",
  awaiting_qr: "Chờ quét QR",
  connected: "Đang kết nối",
  blocked: "Bị khóa",
  down: "Mất kết nối",
};

export const MESSAGE_STATUS_LABEL: Record<Message["status"], string> = {
  received: "Đã nhận",
  draft: "Nháp",
  queued: "Đang chờ gửi",
  sent: "Đã gửi",
  failed: "Gửi lỗi",
  rejected: "Bị từ chối",
};

export const INTAKE_FIELD_LABEL: Record<string, string> = {
  chief_complaint: "Lý do đến khám",
  onset_duration: "Thời gian khởi phát",
  affected_area: "Vùng bị ảnh hưởng",
  previous_treatments: "Đã điều trị trước đó",
  allergies: "Dị ứng",
  current_medications: "Thuốc đang dùng",
  patient_goal: "Mong muốn của khách",
};

export const KB_STATUS_LABEL: Record<string, string> = {
  pending: "Chờ xử lý",
  indexing: "Đang lập chỉ mục",
  ready: "Sẵn sàng",
  failed: "Lỗi",
};

export const APPOINTMENT_STATUS_LABEL: Record<string, string> = {
  booked: "Đã đặt",
  confirmed: "Đã xác nhận",
  arrived: "Đã đến",
  in_progress: "Đang thực hiện",
  completed: "Hoàn thành",
  cancelled: "Đã hủy",
  missed: "Không đến",
};

export const CONSENT_KIND_LABEL: Record<string, string> = {
  messaging: "Nhận tin nhắn",
  marketing: "Nhận tin marketing",
  media: "Ảnh / phương tiện",
  data_processing: "Xử lý dữ liệu",
};

export const GENDER_LABEL: Record<string, string> = {
  female: "Nữ",
  male: "Nam",
  other: "Khác",
  unknown: "Chưa rõ",
};
