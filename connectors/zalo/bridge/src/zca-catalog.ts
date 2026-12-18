/**
 * Complete catalog of all 142 safe `zca-js@2.1.2` API methods, argument hydration for base64
 * attachments, and result normalization with sensitive-field redaction.
 */
import type { AttachmentSource } from "zca-js";
import { readImageDimensions } from "./image-dimensions.js";

/** Functional domain grouping for safe `zca-js` actions. */
export type ZcaActionCategory =
  | "messaging"
  | "reminders_notes_polls"
  | "friends_contacts"
  | "groups"
  | "conversations_labels"
  | "business_autoreply"
  | "profile_settings"
  | "stickers";

/** Safety classification controlling KillSwitch and AccountSafety gating. */
export type ZcaActionKind = "read" | "write" | "send";

/** Metadata and parameter guide for a single callable `zca-js` API method. */
export type ZcaActionSpec = {
  action: string;
  category: ZcaActionCategory;
  kind: ZcaActionKind;
  summary: string;
  args_hint: string;
  sample_args: unknown[];
};

/** `API` members blocked from dynamic dispatch (internal session, cookie, transport, or custom hooks). */
export const FORBIDDEN_ZCA_METHODS: ReadonlySet<string> = new Set([
  "getContext",
  "getCookie",
  "keepAlive",
  "custom",
  "listener",
  "zpwServiceMap",
]);

/** Full catalog of all 142 safe `zca-js@2.1.2` API actions grouped across 8 categories. */
export const ZCA_ACTION_CATALOG: readonly ZcaActionSpec[] = [
  // ── messaging (17) ────────────────────────────────────────────────────────
  {
    action: "sendMessage",
    category: "messaging",
    kind: "send",
    summary: "Gửi tin nhắn văn bản hoặc kèm tệp đính kèm, trích dẫn, nhắc tên vào hội thoại.",
    args_hint: "(message: MessageContent | string, threadId: string, type?: ThreadType)",
    sample_args: [{ msg: "Xin chào", ttl: 0 }, "0123456789", 0],
  },
  {
    action: "sendLink",
    category: "messaging",
    kind: "send",
    summary: "Gửi tin nhắn kèm liên kết xem trước tới người dùng hoặc nhóm.",
    args_hint: "(options: { link: string; msg?: string; ttl?: number }, threadId: string, type?: ThreadType)",
    sample_args: [{ link: "https://example.com", msg: "Xem liên kết" }, "0123456789", 0],
  },
  {
    action: "sendCard",
    category: "messaging",
    kind: "send",
    summary: "Gửi danh thiếp Zalo của một người dùng vào hội thoại.",
    args_hint: "(options: { userId: string; phoneNumber?: string; ttl?: number }, threadId: string, type?: ThreadType)",
    sample_args: [{ userId: "1234567890", phoneNumber: "0901234567" }, "0123456789", 0],
  },
  {
    action: "sendBankCard",
    category: "messaging",
    kind: "send",
    summary: "Gửi thẻ thông tin tài khoản ngân hàng vào hội thoại.",
    args_hint: "(payload: { binBank: BinBankCard; numAccBank: string; nameAccBank?: string }, threadId: string, type?: ThreadType)",
    sample_args: [
      { binBank: 970436, numAccBank: "0123456789", nameAccBank: "NGUYEN VAN A" },
      "0123456789",
      0,
    ],
  },
  {
    action: "sendVoice",
    category: "messaging",
    kind: "send",
    summary: "Gửi tin nhắn thoại từ URL âm thanh tới hội thoại.",
    args_hint: "(options: { voiceUrl: string; ttl?: number }, threadId: string, type?: ThreadType)",
    sample_args: [{ voiceUrl: "https://example.com/voice.aac" }, "0123456789", 0],
  },
  {
    action: "sendVideo",
    category: "messaging",
    kind: "send",
    summary: "Gửi video kèm ảnh đại diện từ URL tới hội thoại.",
    args_hint: "(options: { videoUrl: string; thumbnailUrl: string; msg?: string; duration?: number; width?: number; height?: number; ttl?: number }, threadId: string, type?: ThreadType)",
    sample_args: [
      {
        videoUrl: "https://example.com/video.mp4",
        thumbnailUrl: "https://example.com/thumb.jpg",
        duration: 5000,
        width: 1280,
        height: 720,
      },
      "0123456789",
      0,
    ],
  },
  {
    action: "sendSticker",
    category: "messaging",
    kind: "send",
    summary: "Gửi nhãn dán (sticker) theo mã sticker và bộ nhãn dán vào hội thoại.",
    args_hint: "(sticker: { id: number; cateId: number; type: number }, threadId: string, type?: ThreadType)",
    sample_args: [{ id: 23339, cateId: 10425, type: 7 }, "0123456789", 0],
  },
  {
    action: "forwardMessage",
    category: "messaging",
    kind: "send",
    summary: "Chuyển tiếp nội dung tin nhắn tới một hoặc nhiều hội thoại.",
    args_hint: "(payload: { message: string; ttl?: number; reference?: { id: string; ts: number; logSrcType: number; fwLvl: number } }, threadIds: string[], type?: ThreadType)",
    sample_args: [{ message: "Nội dung chuyển tiếp" }, ["0123456789"], 0],
  },
  {
    action: "addReaction",
    category: "messaging",
    kind: "send",
    summary: "Thả biểu tượng cảm xúc vào một tin nhắn cụ thể.",
    args_hint: "(icon: Reactions | CustomReaction, dest: { data: { msgId: string; cliMsgId: string }; threadId: string; type: ThreadType })",
    sample_args: [
      "/-heart",
      { data: { msgId: "10001", cliMsgId: "20001" }, threadId: "0123456789", type: 0 },
    ],
  },
  {
    action: "undo",
    category: "messaging",
    kind: "send",
    summary: "Thu hồi tin nhắn đã gửi trong hội thoại.",
    args_hint: "(payload: { msgId: string | number; cliMsgId: string | number }, threadId: string, type?: ThreadType)",
    sample_args: [{ msgId: "10001", cliMsgId: "20001" }, "0123456789", 0],
  },
  {
    action: "deleteMessage",
    category: "messaging",
    kind: "write",
    summary: "Xóa một tin nhắn ở phía mình hoặc phía người nhận.",
    args_hint: "(dest: { data: { cliMsgId: string; msgId: string; uidFrom: string }; threadId: string; type?: ThreadType }, onlyMe?: boolean)",
    sample_args: [
      {
        data: { cliMsgId: "20001", msgId: "10001", uidFrom: "1234567890" },
        threadId: "0123456789",
        type: 0,
      },
      true,
    ],
  },
  {
    action: "sendTypingEvent",
    category: "messaging",
    kind: "send",
    summary: "Gửi trạng thái đang nhập tin nhắn tới hội thoại.",
    args_hint: "(threadId: string, type?: ThreadType, destType?: DestType)",
    sample_args: ["0123456789", 0],
  },
  {
    action: "sendDeliveredEvent",
    category: "messaging",
    kind: "send",
    summary: "Gửi xác nhận đã nhận tin nhắn cho một hoặc nhiều tin nhắn.",
    args_hint: "(isSeen: boolean, messages: SendDeliveredEventMessageParams | SendDeliveredEventMessageParams[], type?: ThreadType)",
    sample_args: [
      false,
      [
        {
          msgId: "10001",
          cliMsgId: "20001",
          uidFrom: "1234567890",
          idTo: "0123456789",
          msgType: "webchat",
          st: 1,
          at: 0,
          cmd: 501,
          ts: "1700000000000",
        },
      ],
      0,
    ],
  },
  {
    action: "sendSeenEvent",
    category: "messaging",
    kind: "send",
    summary: "Gửi xác nhận đã xem tin nhắn cho một hoặc nhiều tin nhắn.",
    args_hint: "(messages: SendSeenEventMessageParams | SendSeenEventMessageParams[], type?: ThreadType)",
    sample_args: [
      [
        {
          msgId: "10001",
          cliMsgId: "20001",
          uidFrom: "1234567890",
          idTo: "0123456789",
          msgType: "webchat",
          st: 1,
          at: 0,
          cmd: 501,
          ts: "1700000000000",
        },
      ],
      0,
    ],
  },
  {
    action: "sendReport",
    category: "messaging",
    kind: "send",
    summary: "Báo cáo vi phạm đối với người dùng hoặc hội thoại.",
    args_hint: "(options: { reason: 1 | 2 | 3 } | { reason: 0; content: string }, threadId: string, type?: ThreadType)",
    sample_args: [{ reason: 2 }, "0123456789", 0],
  },
  {
    action: "uploadAttachment",
    category: "messaging",
    kind: "write",
    summary: "Tải lên tệp/ảnh đính kèm để lấy URL và metadata trước khi gửi.",
    args_hint: "(sources: AttachmentSource | AttachmentSource[], threadId: string, type?: ThreadType)",
    sample_args: [
      [{ __attachment_base64: "<base64>", filename: "photo.jpg" }],
      "0123456789",
      0,
    ],
  },
  {
    action: "parseLink",
    category: "messaging",
    kind: "read",
    summary: "Phân tích metadata xem trước (tiêu đề, mô tả, ảnh) của một URL.",
    args_hint: "(link: string)",
    sample_args: ["https://example.com"],
  },

  // ── reminders_notes_polls (16) ────────────────────────────────────────────
  {
    action: "createReminder",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Tạo nhắc hẹn mới trong hội thoại cá nhân hoặc nhóm.",
    args_hint: "(options: { title: string; emoji?: string; startTime?: number; repeat?: ReminderRepeatMode }, threadId: string, type?: ThreadType)",
    sample_args: [{ title: "Họp giao ban", startTime: 1735689600000, repeat: 0 }, "0123456789", 1],
  },
  {
    action: "editReminder",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Chỉnh sửa nội dung hoặc thời gian của nhắc hẹn đã tạo.",
    args_hint: "(options: { title: string; topicId: string; emoji?: string; startTime?: number; repeat?: ReminderRepeatMode }, threadId: string, type?: ThreadType)",
    sample_args: [
      {
        title: "Họp giao ban (đã cập nhật)",
        topicId: "rem_001",
        startTime: 1735693200000,
        repeat: 0,
      },
      "0123456789",
      1,
    ],
  },
  {
    action: "removeReminder",
    category: "reminders_notes_polls",
    kind: "write",
    summary: "Xóa nhắc hẹn khỏi hội thoại cá nhân hoặc nhóm.",
    args_hint: "(reminderId: string, threadId: string, type?: ThreadType)",
    sample_args: ["rem_001", "0123456789", 1],
  },
  {
    action: "getReminder",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy thông tin chi tiết của một nhắc hẹn theo mã.",
    args_hint: "(reminderId: string)",
    sample_args: ["rem_001"],
  },
  {
    action: "getListReminder",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy danh sách nhắc hẹn của một hội thoại có phân trang.",
    args_hint: "(options: { page?: number; count?: number }, threadId: string, type?: ThreadType)",
    sample_args: [{ page: 1, count: 20 }, "0123456789", 1],
  },
  {
    action: "getReminderResponses",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy danh sách thành viên đồng ý hoặc từ chối nhắc hẹn.",
    args_hint: "(reminderId: string)",
    sample_args: ["rem_001"],
  },
  {
    action: "createNote",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Tạo ghi chú mới trong bảng tin của nhóm.",
    args_hint: "(options: { title: string; pinAct?: boolean }, groupId: string)",
    sample_args: [{ title: "Lịch trực tuần này", pinAct: true }, "group_001"],
  },
  {
    action: "editNote",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Chỉnh sửa ghi chú đã có trong nhóm.",
    args_hint: "(options: { title: string; topicId: string; pinAct?: boolean }, groupId: string)",
    sample_args: [
      { title: "Lịch trực tuần này (cập nhật)", topicId: "note_001", pinAct: true },
      "group_001",
    ],
  },
  {
    action: "getListBoard",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy danh sách bảng tin nhóm (ghi chú, bình chọn, tin nhắn ghim).",
    args_hint: "(options: { page?: number; count?: number }, groupId: string)",
    sample_args: [{ page: 1, count: 20 }, "group_001"],
  },
  {
    action: "getFriendBoardList",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy danh sách mục bảng tin trong hội thoại 1-1 với bạn bè.",
    args_hint: "(conversationId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "createPoll",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Tạo cuộc bình chọn mới trong nhóm.",
    args_hint: "(options: { question: string; options: string[]; expiredTime?: number; allowMultiChoices?: boolean; allowAddNewOption?: boolean; hideVotePreview?: boolean; isAnonymous?: boolean }, groupId: string)",
    sample_args: [
      { question: "Chọn khung giờ họp?", options: ["09:00", "14:00"], allowMultiChoices: false },
      "group_001",
    ],
  },
  {
    action: "getPollDetail",
    category: "reminders_notes_polls",
    kind: "read",
    summary: "Lấy chi tiết câu hỏi, phương án và kết quả bình chọn.",
    args_hint: "(pollId: number)",
    sample_args: [123456],
  },
  {
    action: "votePoll",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Bỏ phiếu cho một hoặc nhiều phương án trong cuộc bình chọn.",
    args_hint: "(pollId: number, optionId: number | number[])",
    sample_args: [123456, [1]],
  },
  {
    action: "addPollOptions",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Thêm phương án lựa chọn mới vào cuộc bình chọn đang mở.",
    args_hint: "(payload: { pollId: number; options: { voted: boolean; content: string }[]; votedOptionIds: number[] })",
    sample_args: [
      { pollId: 123456, options: [{ voted: true, content: "16:00" }], votedOptionIds: [] },
    ],
  },
  {
    action: "sharePoll",
    category: "reminders_notes_polls",
    kind: "send",
    summary: "Chia sẻ lại cuộc bình chọn trong nhóm.",
    args_hint: "(pollId: number)",
    sample_args: [123456],
  },
  {
    action: "lockPoll",
    category: "reminders_notes_polls",
    kind: "write",
    summary: "Khóa cuộc bình chọn để ngừng nhận thêm lượt bầu.",
    args_hint: "(pollId: number)",
    sample_args: [123456],
  },

  // ── friends_contacts (26) ─────────────────────────────────────────────────
  {
    action: "getAllFriends",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách bạn bè của tài khoản Zalo.",
    args_hint: "(count?: number, page?: number, avatarSize?: AvatarSize)",
    sample_args: [20000, 1],
  },
  {
    action: "getCloseFriends",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách bạn thân của tài khoản.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "getFriendOnlines",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách bạn bè đang trực tuyến.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "lastOnline",
    category: "friends_contacts",
    kind: "read",
    summary: "Kiểm tra thời điểm hoạt động gần nhất của một người dùng.",
    args_hint: "(uid: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "findUser",
    category: "friends_contacts",
    kind: "read",
    summary: "Tìm thông tin người dùng Zalo theo số điện thoại.",
    args_hint: "(phoneNumber: string, avatarSize?: AvatarSize)",
    sample_args: ["0901234567"],
  },
  {
    action: "findUserByUsername",
    category: "friends_contacts",
    kind: "read",
    summary: "Tìm thông tin người dùng Zalo theo username.",
    args_hint: "(username: string, avatarSize?: AvatarSize)",
    sample_args: ["zalo_username"],
  },
  {
    action: "getMultiUsersByPhones",
    category: "friends_contacts",
    kind: "read",
    summary: "Tra cứu hàng loạt người dùng Zalo theo danh sách số điện thoại.",
    args_hint: "(phoneNumbers: string | string[], avatarSize?: AvatarSize)",
    sample_args: [["0901234567", "0909876543"]],
  },
  {
    action: "getUserInfo",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy hồ sơ chi tiết của một hoặc nhiều người dùng theo userId.",
    args_hint: "(userId: string | string[], avatarSize?: AvatarSize)",
    sample_args: ["0123456789"],
  },
  {
    action: "getAvatarUrlProfile",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy đường dẫn ảnh đại diện của một hoặc nhiều người dùng.",
    args_hint: "(friendIds: string | string[], avatarSize?: AvatarSize)",
    sample_args: [["0123456789"], 240],
  },
  {
    action: "getFullAvatar",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy URL ảnh đại diện kích thước đầy đủ của một người dùng.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "getQR",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy mã QR kết bạn Zalo của một hoặc nhiều người dùng.",
    args_hint: "(userId: string | string[])",
    sample_args: ["0123456789"],
  },
  {
    action: "getRelatedFriendGroup",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách nhóm chung với một hoặc nhiều bạn bè.",
    args_hint: "(friendId: string | string[])",
    sample_args: ["0123456789"],
  },
  {
    action: "getAliasList",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách tên gợi nhớ (biệt danh) đã đặt cho bạn bè.",
    args_hint: "(count?: number, page?: number)",
    sample_args: [100, 1],
  },
  {
    action: "changeFriendAlias",
    category: "friends_contacts",
    kind: "write",
    summary: "Đặt hoặc đổi tên gợi nhớ cho một người bạn.",
    args_hint: "(alias: string, friendId: string)",
    sample_args: ["Khách hàng VIP", "0123456789"],
  },
  {
    action: "removeFriendAlias",
    category: "friends_contacts",
    kind: "write",
    summary: "Xóa tên gợi nhớ của một người bạn.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "sendFriendRequest",
    category: "friends_contacts",
    kind: "send",
    summary: "Gửi lời mời kết bạn kèm lời chào tới một người dùng.",
    args_hint: "(msg: string, userId: string)",
    sample_args: ["Xin chào, kết bạn Zalo nhé!", "0123456789"],
  },
  {
    action: "acceptFriendRequest",
    category: "friends_contacts",
    kind: "write",
    summary: "Chấp nhận lời mời kết bạn từ người dùng.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "rejectFriendRequest",
    category: "friends_contacts",
    kind: "write",
    summary: "Từ chối lời mời kết bạn đã nhận.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "undoFriendRequest",
    category: "friends_contacts",
    kind: "write",
    summary: "Thu hồi lời mời kết bạn đã gửi đi.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "getSentFriendRequest",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách lời mời kết bạn đã gửi đang chờ phản hồi.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "getFriendRequestStatus",
    category: "friends_contacts",
    kind: "read",
    summary: "Kiểm tra trạng thái quan hệ bạn bè và lời mời kết bạn với một người dùng.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "getFriendRecommendations",
    category: "friends_contacts",
    kind: "read",
    summary: "Lấy danh sách gợi ý kết bạn và lời mời kết bạn đến.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "removeFriend",
    category: "friends_contacts",
    kind: "write",
    summary: "Hủy kết bạn với một người dùng.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "blockUser",
    category: "friends_contacts",
    kind: "write",
    summary: "Chặn tin nhắn và tương tác từ một người dùng.",
    args_hint: "(userId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "unblockUser",
    category: "friends_contacts",
    kind: "write",
    summary: "Bỏ chặn một người dùng đã chặn trước đó.",
    args_hint: "(userId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "blockViewFeed",
    category: "friends_contacts",
    kind: "write",
    summary: "Bật hoặc tắt chặn xem nhật ký đối với một người dùng.",
    args_hint: "(isBlockFeed: boolean, userId: string)",
    sample_args: [true, "0123456789"],
  },

  // ── groups (31) ───────────────────────────────────────────────────────────
  {
    action: "getAllGroups",
    category: "groups",
    kind: "read",
    summary: "Lấy danh sách mã toàn bộ nhóm mà tài khoản đang tham gia.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "getGroupInfo",
    category: "groups",
    kind: "read",
    summary: "Lấy thông tin chi tiết của một hoặc nhiều nhóm.",
    args_hint: "(groupId: string | string[])",
    sample_args: ["group_001"],
  },
  {
    action: "getGroupMembersInfo",
    category: "groups",
    kind: "read",
    summary: "Lấy thông tin hồ sơ của một hoặc nhiều thành viên nhóm.",
    args_hint: "(memberId: string | string[])",
    sample_args: [["0123456789"]],
  },
  {
    action: "getGroupChatHistory",
    category: "groups",
    kind: "read",
    summary: "Lấy lịch sử tin nhắn gần nhất của một nhóm.",
    args_hint: "(groupId: string, count?: number)",
    sample_args: ["group_001", 20],
  },
  {
    action: "createGroup",
    category: "groups",
    kind: "send",
    summary: "Tạo nhóm mới với danh sách thành viên và tùy chọn tên, ảnh nhóm.",
    args_hint: "(options: { members: string[]; name?: string; avatarSource?: AttachmentSource })",
    sample_args: [{ name: "Nhóm CSKH", members: ["0123456789", "0987654321"] }],
  },
  {
    action: "addUserToGroup",
    category: "groups",
    kind: "send",
    summary: "Thêm một hoặc nhiều người dùng vào nhóm.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: [["0123456789"], "group_001"],
  },
  {
    action: "inviteUserToGroups",
    category: "groups",
    kind: "send",
    summary: "Mời một người dùng tham gia một hoặc nhiều nhóm.",
    args_hint: "(userId: string, groupId: string | string[])",
    sample_args: ["0123456789", ["group_001"]],
  },
  {
    action: "removeUserFromGroup",
    category: "groups",
    kind: "write",
    summary: "Mời ra khỏi nhóm một hoặc nhiều thành viên.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: [["0123456789"], "group_001"],
  },
  {
    action: "leaveGroup",
    category: "groups",
    kind: "write",
    summary: "Rời khỏi một nhóm (hỗ trợ chế độ rời nhóm im lặng).",
    args_hint: "(groupId: string, silent?: boolean)",
    sample_args: ["group_001", false],
  },
  {
    action: "disperseGroup",
    category: "groups",
    kind: "write",
    summary: "Giải tán nhóm hiện tại (chỉ trưởng nhóm thực hiện được).",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "changeGroupName",
    category: "groups",
    kind: "write",
    summary: "Đổi tên hiển thị của nhóm.",
    args_hint: "(name: string, groupId: string)",
    sample_args: ["Nhóm CSKH 24/7", "group_001"],
  },
  {
    action: "changeGroupAvatar",
    category: "groups",
    kind: "write",
    summary: "Đổi ảnh đại diện của nhóm.",
    args_hint: "(avatarSource: AttachmentSource, groupId: string)",
    sample_args: [{ __attachment_base64: "<base64>", filename: "group.png" }, "group_001"],
  },
  {
    action: "changeGroupOwner",
    category: "groups",
    kind: "write",
    summary: "Chuyển quyền trưởng nhóm cho một thành viên khác.",
    args_hint: "(memberId: string, groupId: string)",
    sample_args: ["0123456789", "group_001"],
  },
  {
    action: "addGroupDeputy",
    category: "groups",
    kind: "write",
    summary: "Bổ nhiệm một hoặc nhiều thành viên làm phó nhóm.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: ["0123456789", "group_001"],
  },
  {
    action: "removeGroupDeputy",
    category: "groups",
    kind: "write",
    summary: "Gỡ quyền phó nhóm của một hoặc nhiều thành viên.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: ["0123456789", "group_001"],
  },
  {
    action: "getGroupBlockedMember",
    category: "groups",
    kind: "read",
    summary: "Lấy danh sách thành viên bị chặn khỏi nhóm.",
    args_hint: "(payload: { page?: number; count?: number }, groupId: string)",
    sample_args: [{ page: 1, count: 50 }, "group_001"],
  },
  {
    action: "addGroupBlockedMember",
    category: "groups",
    kind: "write",
    summary: "Thêm một hoặc nhiều người dùng vào danh sách chặn của nhóm.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: ["0123456789", "group_001"],
  },
  {
    action: "removeGroupBlockedMember",
    category: "groups",
    kind: "write",
    summary: "Gỡ một hoặc nhiều người dùng khỏi danh sách chặn của nhóm.",
    args_hint: "(memberId: string | string[], groupId: string)",
    sample_args: ["0123456789", "group_001"],
  },
  {
    action: "getPendingGroupMembers",
    category: "groups",
    kind: "read",
    summary: "Lấy danh sách yêu cầu xin tham gia nhóm đang chờ duyệt.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "reviewPendingMemberRequest",
    category: "groups",
    kind: "write",
    summary: "Phê duyệt hoặc từ chối yêu cầu tham gia nhóm.",
    args_hint: "(payload: { members: string | string[]; isApprove: boolean }, groupId: string)",
    sample_args: [{ members: ["0123456789"], isApprove: true }, "group_001"],
  },
  {
    action: "enableGroupLink",
    category: "groups",
    kind: "write",
    summary: "Bật và tạo liên kết mời tham gia nhóm.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "disableGroupLink",
    category: "groups",
    kind: "write",
    summary: "Tắt liên kết mời tham gia nhóm.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "getGroupLinkDetail",
    category: "groups",
    kind: "read",
    summary: "Lấy thông tin liên kết mời hiện tại của nhóm.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "getGroupLinkInfo",
    category: "groups",
    kind: "read",
    summary: "Xem trước thông tin nhóm từ đường dẫn mời tham gia.",
    args_hint: "(payload: { link: string; memberPage?: number })",
    sample_args: [{ link: "https://zalo.me/g/abcdef123", memberPage: 1 }],
  },
  {
    action: "joinGroupLink",
    category: "groups",
    kind: "write",
    summary: "Tham gia nhóm thông qua đường dẫn mời.",
    args_hint: "(link: string)",
    sample_args: ["https://zalo.me/g/abcdef123"],
  },
  {
    action: "getGroupInviteBoxList",
    category: "groups",
    kind: "read",
    summary: "Lấy danh sách lời mời vào nhóm đang chờ trong hộp thư mời.",
    args_hint: "(payload?: { mpage?: number; page?: number; invPerPage?: number; mcount?: number })",
    sample_args: [{ page: 1, invPerPage: 12 }],
  },
  {
    action: "getGroupInviteBoxInfo",
    category: "groups",
    kind: "read",
    summary: "Lấy thông tin chi tiết một lời mời vào nhóm trong hộp thư mời.",
    args_hint: "(payload: { groupId: string; mpage?: number; mcount?: number })",
    sample_args: [{ groupId: "group_001", mpage: 1, mcount: 10 }],
  },
  {
    action: "joinGroupInviteBox",
    category: "groups",
    kind: "write",
    summary: "Chấp nhận và tham gia nhóm từ hộp thư lời mời.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },
  {
    action: "deleteGroupInviteBox",
    category: "groups",
    kind: "write",
    summary: "Xóa lời mời vào nhóm (có thể chặn lời mời trong tương lai).",
    args_hint: "(groupId: string | string[], blockFutureInvite?: boolean)",
    sample_args: ["group_001", false],
  },
  {
    action: "updateGroupSettings",
    category: "groups",
    kind: "write",
    summary: "Cập nhật các quyền và thiết lập quản trị của nhóm.",
    args_hint: "(options: { blockName?: boolean; signAdminMsg?: boolean; setTopicOnly?: boolean; enableMsgHistory?: boolean; joinAppr?: boolean; lockCreatePost?: boolean; lockCreatePoll?: boolean; lockSendMsg?: boolean; lockViewMember?: boolean }, groupId: string)",
    sample_args: [{ joinAppr: true, enableMsgHistory: true }, "group_001"],
  },
  {
    action: "upgradeGroupToCommunity",
    category: "groups",
    kind: "write",
    summary: "Nâng cấp nhóm thường thành cộng đồng.",
    args_hint: "(groupId: string)",
    sample_args: ["group_001"],
  },

  // ── conversations_labels (18) ─────────────────────────────────────────────
  {
    action: "getLabels",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy toàn bộ nhãn phân loại hội thoại và phiên bản hiện tại.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "updateLabels",
    category: "conversations_labels",
    kind: "write",
    summary: "Cập nhật danh sách nhãn phân loại và gán nhãn hội thoại.",
    args_hint: "(payload: { labelData: LabelData[]; version: number })",
    sample_args: [
      {
        labelData: [
          {
            id: 1,
            text: "Khách mới",
            textKey: "",
            conversations: ["0123456789"],
            color: "#ff5722",
            offset: 0,
            emoji: "",
            createTime: 1700000000000,
          },
        ],
        version: 1,
      },
    ],
  },
  {
    action: "getUnreadMark",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách hội thoại đang được đánh dấu chưa đọc.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "addUnreadMark",
    category: "conversations_labels",
    kind: "write",
    summary: "Đánh dấu chưa đọc cho một hội thoại.",
    args_hint: "(threadId: string, type?: ThreadType)",
    sample_args: ["0123456789", 0],
  },
  {
    action: "removeUnreadMark",
    category: "conversations_labels",
    kind: "write",
    summary: "Bỏ đánh dấu chưa đọc cho một hội thoại.",
    args_hint: "(threadId: string, type?: ThreadType)",
    sample_args: ["0123456789", 0],
  },
  {
    action: "getPinConversations",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách các hội thoại đang được ghim lên đầu.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "setPinnedConversations",
    category: "conversations_labels",
    kind: "write",
    summary: "Ghim hoặc bỏ ghim một hoặc nhiều hội thoại.",
    args_hint: "(pinned: boolean, threadId: string | string[], type?: ThreadType)",
    sample_args: [true, "0123456789", 0],
  },
  {
    action: "getMute",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách hội thoại đang bị tắt thông báo.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "setMute",
    category: "conversations_labels",
    kind: "write",
    summary: "Tắt hoặc bật lại thông báo cho một hội thoại.",
    args_hint: "(params: { duration?: MuteDuration | number; action?: MuteAction } | undefined, threadID: string, type?: ThreadType)",
    sample_args: [{ duration: 3600, action: 1 }, "0123456789", 0],
  },
  {
    action: "getArchivedChatList",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách hội thoại đã lưu trữ.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "updateArchivedChatList",
    category: "conversations_labels",
    kind: "write",
    summary: "Lưu trữ hoặc bỏ lưu trữ một hoặc nhiều hội thoại.",
    args_hint: "(isArchived: boolean, conversations: { id: string; type: ThreadType } | { id: string; type: ThreadType }[])",
    sample_args: [true, { id: "0123456789", type: 0 }],
  },
  {
    action: "getAutoDeleteChat",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách hội thoại đang bật tin nhắn tự xóa.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "updateAutoDeleteChat",
    category: "conversations_labels",
    kind: "write",
    summary: "Thiết lập thời gian tự xóa tin nhắn cho hội thoại.",
    args_hint: "(ttl: ChatTTL, threadId: string, type?: ThreadType)",
    sample_args: [86400000, "0123456789", 0],
  },
  {
    action: "getHiddenConversations",
    category: "conversations_labels",
    kind: "read",
    summary: "Lấy danh sách hội thoại đang bị ẩn.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "setHiddenConversations",
    category: "conversations_labels",
    kind: "write",
    summary: "Ẩn hoặc hiện lại một hoặc nhiều hội thoại.",
    args_hint: "(hidden: boolean, threadId: string | string[], type?: ThreadType)",
    sample_args: [true, "0123456789", 0],
  },
  {
    action: "updateHiddenConversPin",
    category: "conversations_labels",
    kind: "write",
    summary: "Cập nhật mã PIN bảo vệ hội thoại ẩn.",
    args_hint: "(pin: string)",
    sample_args: ["1234"],
  },
  {
    action: "resetHiddenConversPin",
    category: "conversations_labels",
    kind: "write",
    summary: "Đặt lại mã PIN của các hội thoại ẩn.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "deleteChat",
    category: "conversations_labels",
    kind: "write",
    summary: "Xóa lịch sử hội thoại tính từ tin nhắn cuối trở về trước.",
    args_hint: "(lastMessage: { ownerId: string; cliMsgId: string; globalMsgId: string }, threadId: string, type?: ThreadType)",
    sample_args: [
      { ownerId: "1234567890", cliMsgId: "20001", globalMsgId: "10001" },
      "0123456789",
      0,
    ],
  },

  // ── business_autoreply (18) ───────────────────────────────────────────────
  {
    action: "getBizAccount",
    category: "business_autoreply",
    kind: "read",
    summary: "Lấy thông tin tài khoản Zalo Business của một người dùng.",
    args_hint: "(friendId: string)",
    sample_args: ["0123456789"],
  },
  {
    action: "getCatalogList",
    category: "business_autoreply",
    kind: "read",
    summary: "Lấy danh sách danh mục sản phẩm/dịch vụ Zalo Business.",
    args_hint: "(payload?: { limit?: number; lastProductId?: number; page?: number })",
    sample_args: [{ limit: 20, page: 0 }],
  },
  {
    action: "createCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Tạo danh mục sản phẩm/dịch vụ mới trên Zalo Business.",
    args_hint: "(catalogName: string)",
    sample_args: ["Danh mục dịch vụ chính"],
  },
  {
    action: "updateCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Đổi tên danh mục sản phẩm/dịch vụ hiện có.",
    args_hint: "(payload: { catalogId: string; catalogName: string })",
    sample_args: [{ catalogId: "cat_001", catalogName: "Danh mục giải pháp" }],
  },
  {
    action: "deleteCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Xóa một danh mục sản phẩm/dịch vụ theo mã.",
    args_hint: "(catalogId: string)",
    sample_args: ["cat_001"],
  },
  {
    action: "getProductCatalogList",
    category: "business_autoreply",
    kind: "read",
    summary: "Lấy danh sách sản phẩm thuộc một danh mục Zalo Business.",
    args_hint: "(payload: { catalogId: string; limit?: number; versionCatalog?: number; lastProductId?: string; page?: number })",
    sample_args: [{ catalogId: "cat_001", limit: 50, page: 0 }],
  },
  {
    action: "createProductCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Thêm sản phẩm/dịch vụ mới vào danh mục Zalo Business.",
    args_hint: "(payload: { catalogId: string; productName: string; price: string; description: string; files?: AttachmentSource[]; product_photos?: string[] })",
    sample_args: [
      {
        catalogId: "cat_001",
        productName: "Gói dịch vụ tiêu chuẩn",
        price: "500000",
        description: "Gói hỗ trợ vận hành định kỳ",
      },
    ],
  },
  {
    action: "updateProductCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Cập nhật thông tin và ảnh của sản phẩm trong danh mục.",
    args_hint: "(payload: { catalogId: string; productId: string; productName: string; price: string; description: string; createTime: number; files?: AttachmentSource[]; product_photos?: string[] })",
    sample_args: [
      {
        catalogId: "cat_001",
        productId: "prod_001",
        productName: "Gói dịch vụ nâng cao",
        price: "750000",
        description: "Gói hỗ trợ chuyên sâu và báo cáo",
        createTime: 1700000000000,
      },
    ],
  },
  {
    action: "deleteProductCatalog",
    category: "business_autoreply",
    kind: "write",
    summary: "Xóa một hoặc nhiều sản phẩm khỏi danh mục.",
    args_hint: "(payload: { productIds: string | string[]; catalogId: string })",
    sample_args: [{ productIds: ["prod_001"], catalogId: "cat_001" }],
  },
  {
    action: "uploadProductPhoto",
    category: "business_autoreply",
    kind: "write",
    summary: "Tải ảnh sản phẩm lên máy chủ Zalo để gắn vào danh mục.",
    args_hint: "(payload: { file: AttachmentSource })",
    sample_args: [{ file: { __attachment_base64: "<base64>", filename: "product.jpg" } }],
  },
  {
    action: "getQuickMessageList",
    category: "business_autoreply",
    kind: "read",
    summary: "Lấy danh sách mẫu tin nhắn nhanh của tài khoản.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "addQuickMessage",
    category: "business_autoreply",
    kind: "write",
    summary: "Tạo mẫu tin nhắn nhanh mới theo phím tắt từ khóa.",
    args_hint: "(addPayload: { keyword: string; title: string; media?: AttachmentSource })",
    sample_args: [{ keyword: "/gio", title: "Giờ làm việc 08:00 - 20:00 mỗi ngày." }],
  },
  {
    action: "updateQuickMessage",
    category: "business_autoreply",
    kind: "write",
    summary: "Cập nhật nội dung hoặc ảnh đính kèm của mẫu tin nhắn nhanh.",
    args_hint: "(updatePayload: { keyword: string; title: string; media?: AttachmentSource }, itemId: number)",
    sample_args: [{ keyword: "/gio", title: "Giờ làm việc 07:30 - 20:00 mỗi ngày." }, 101],
  },
  {
    action: "removeQuickMessage",
    category: "business_autoreply",
    kind: "write",
    summary: "Xóa một hoặc nhiều mẫu tin nhắn nhanh theo mã.",
    args_hint: "(itemIds: number | number[])",
    sample_args: [[101]],
  },
  {
    action: "getAutoReplyList",
    category: "business_autoreply",
    kind: "read",
    summary: "Lấy danh sách kịch bản trả lời tự động Zalo Business.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "createAutoReply",
    category: "business_autoreply",
    kind: "write",
    summary: "Tạo kịch bản trả lời tin nhắn tự động mới.",
    args_hint: "(payload: { content: string; isEnable: boolean; startTime: number; endTime: number; scope: AutoReplyScope; uids?: string | string[] })",
    sample_args: [
      {
        content: "Cảm ơn bạn đã nhắn tin, chúng tôi sẽ phản hồi sớm!",
        isEnable: true,
        startTime: 0,
        endTime: 0,
        scope: 0,
      },
    ],
  },
  {
    action: "updateAutoReply",
    category: "business_autoreply",
    kind: "write",
    summary: "Cập nhật nội dung, khung giờ hoặc phạm vi của kịch bản trả lời tự động.",
    args_hint: "(payload: { id: number; content: string; isEnable: boolean; startTime: number; endTime: number; scope: AutoReplyScope; uids?: string | string[] })",
    sample_args: [
      {
        id: 1,
        content: "Ngoài giờ làm việc, vui lòng để lại số điện thoại.",
        isEnable: true,
        startTime: 0,
        endTime: 0,
        scope: 0,
      },
    ],
  },
  {
    action: "deleteAutoReply",
    category: "business_autoreply",
    kind: "write",
    summary: "Xóa một kịch bản trả lời tự động theo mã.",
    args_hint: "(id: number)",
    sample_args: [1],
  },

  // ── profile_settings (12) ─────────────────────────────────────────────────
  {
    action: "getOwnId",
    category: "profile_settings",
    kind: "read",
    summary: "Lấy userId của chính tài khoản Zalo đang đăng nhập.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "fetchAccountInfo",
    category: "profile_settings",
    kind: "read",
    summary: "Lấy thông tin hồ sơ chi tiết của tài khoản đang đăng nhập.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "getSettings",
    category: "profile_settings",
    kind: "read",
    summary: "Lấy toàn bộ cấu hình quyền riêng tư và tùy chọn tài khoản.",
    args_hint: "()",
    sample_args: [],
  },
  {
    action: "updateSettings",
    category: "profile_settings",
    kind: "write",
    summary: "Cập nhật một mục cài đặt quyền riêng tư hoặc tính năng tài khoản.",
    args_hint: "(type: UpdateSettingsType, value: number)",
    sample_args: ["show_online_status", 1],
  },
  {
    action: "updateProfile",
    category: "profile_settings",
    kind: "write",
    summary: "Cập nhật họ tên, ngày sinh, giới tính và thông tin kinh doanh của tài khoản.",
    args_hint: "(payload: { profile: { name: string; dob: `${string}-${string}-${string}`; gender: Gender }; biz?: Partial<{ cate: BusinessCategory; description: string; address: string; website: string; email: string }> })",
    sample_args: [{ profile: { name: "Trợ lý CNB", dob: "1995-01-01", gender: 0 } }],
  },
  {
    action: "updateProfileBio",
    category: "profile_settings",
    kind: "write",
    summary: "Cập nhật dòng giới thiệu (bio/trạng thái) trên trang cá nhân.",
    args_hint: "(status: string)",
    sample_args: ["Trợ lý CNB hỗ trợ công việc 08:00 - 20:00"],
  },
  {
    action: "updateActiveStatus",
    category: "profile_settings",
    kind: "write",
    summary: "Bật hoặc tắt trạng thái đang hoạt động của tài khoản.",
    args_hint: "(active: boolean)",
    sample_args: [true],
  },
  {
    action: "updateLang",
    category: "profile_settings",
    kind: "write",
    summary: "Đổi ngôn ngữ giao diện tài khoản Zalo (VI hoặc EN).",
    args_hint: "(language?: UpdateLangAvailableLanguages)",
    sample_args: ["VI"],
  },
  {
    action: "getAvatarList",
    category: "profile_settings",
    kind: "read",
    summary: "Lấy danh sách ảnh đại diện cũ của tài khoản.",
    args_hint: "(count?: number, page?: number)",
    sample_args: [50, 1],
  },
  {
    action: "changeAccountAvatar",
    category: "profile_settings",
    kind: "write",
    summary: "Thay đổi ảnh đại diện của tài khoản đang đăng nhập.",
    args_hint: "(avatarSource: AttachmentSource)",
    sample_args: [{ __attachment_base64: "<base64>", filename: "avatar.jpg" }],
  },
  {
    action: "deleteAvatar",
    category: "profile_settings",
    kind: "write",
    summary: "Xóa một hoặc nhiều ảnh đại diện khỏi album ảnh đại diện.",
    args_hint: "(photoId: string | string[])",
    sample_args: ["photo_001"],
  },
  {
    action: "reuseAvatar",
    category: "profile_settings",
    kind: "write",
    summary: "Đặt lại một ảnh đại diện cũ làm ảnh đại diện hiện tại.",
    args_hint: "(photoId: string)",
    sample_args: ["photo_001"],
  },

  // ── stickers (4) ──────────────────────────────────────────────────────────
  {
    action: "getStickers",
    category: "stickers",
    kind: "read",
    summary: "Tìm danh sách mã sticker theo từ khóa.",
    args_hint: "(keyword: string)",
    sample_args: ["hello"],
  },
  {
    action: "getStickersDetail",
    category: "stickers",
    kind: "read",
    summary: "Lấy thông tin chi tiết của một hoặc nhiều sticker theo mã.",
    args_hint: "(stickerIds: number | number[])",
    sample_args: [[23339]],
  },
  {
    action: "getStickerCategoryDetail",
    category: "stickers",
    kind: "read",
    summary: "Lấy danh sách sticker thuộc một bộ nhãn dán theo cateId.",
    args_hint: "(cateId: number)",
    sample_args: [10425],
  },
  {
    action: "searchSticker",
    category: "stickers",
    kind: "read",
    summary: "Tìm kiếm bộ nhãn dán theo từ khóa kèm giới hạn số lượng.",
    args_hint: "(keyword: string, limit?: number)",
    sample_args: ["cảm ơn", 20],
  },
];

/** O(1) lookup map from `zca-js` action name to its catalog specification. */
export const ZCA_ACTION_BY_NAME: ReadonlyMap<string, ZcaActionSpec> = new Map(
  ZCA_ACTION_CATALOG.map((spec) => [spec.action, spec]),
);

const MAX_HYDRATE_DEPTH = 6;
const MAX_NORMALIZE_DEPTH = 12;

const IMAGE_EXTENSIONS: ReadonlySet<string> = new Set(["jpg", "jpeg", "png", "webp"]);

const SENSITIVE_RESULT_KEYS_LOWER: ReadonlySet<string> = new Set([
  "cookie",
  "cookies",
  "imei",
  "secretkey",
  "zpwservicemap",
]);

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object") {
    return false;
  }
  if (
    Array.isArray(value) ||
    Buffer.isBuffer(value) ||
    value instanceof Uint8Array ||
    value instanceof Date
  ) {
    return false;
  }
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function tryHydrateAttachment(record: Record<string, unknown>): AttachmentSource | null {
  const rawBase64 =
    typeof record.__attachment_base64 === "string"
      ? record.__attachment_base64
      : typeof record.data_base64 === "string"
        ? record.data_base64
        : null;

  if (rawBase64 === null || typeof record.filename !== "string") {
    return null;
  }

  const trimmedBase64 = rawBase64.trim().replace(/^data:[^;]+;base64,/i, "");
  const trimmedFilename = record.filename.trim();
  const dotIndex = trimmedFilename.lastIndexOf(".");
  if (
    trimmedBase64.length === 0 ||
    dotIndex <= 0 ||
    dotIndex >= trimmedFilename.length - 1
  ) {
    return null;
  }

  const baseName = trimmedFilename.slice(0, dotIndex);
  const ext = trimmedFilename.slice(dotIndex + 1);
  const filename: `${string}.${string}` = `${baseName}.${ext}`;
  const data = Buffer.from(trimmedBase64, "base64");
  const dims = IMAGE_EXTENSIONS.has(ext.toLowerCase())
    ? readImageDimensions(data, ext)
    : null;

  return {
    data,
    filename,
    metadata: {
      totalSize: data.length,
      ...(dims ? { width: dims.width, height: dims.height } : {}),
    },
  };
}

function hydrateValue(value: unknown, depth: number): unknown {
  if (depth > MAX_HYDRATE_DEPTH || value === null || typeof value !== "object") {
    return value;
  }

  if (Array.isArray(value)) {
    return value.map((item) => hydrateValue(item, depth + 1));
  }

  if (!isPlainObject(value)) {
    return value;
  }

  const attachment = tryHydrateAttachment(value);
  if (attachment !== null) {
    return attachment;
  }

  const hydrated: Record<string, unknown> = {};
  for (const [key, entryValue] of Object.entries(value)) {
    hydrated[key] = hydrateValue(entryValue, depth + 1);
  }
  return hydrated;
}

/**
 * Recursively hydrates JSON-encoded attachment markers (`{ __attachment_base64, filename }` or
 * `{ data_base64, filename }`) inside dynamic `zca-js` action arguments into `AttachmentSource`
 * objects with `Buffer` data and parsed image dimensions (for `jpg`/`jpeg`/`png`/`webp`).
 *
 * Traverses arrays and plain objects up to a maximum depth of 6.
 *
 * @param args Positional argument array to pass to a `zca-js` API method.
 * @param depth Current recursion depth (defaults to `0`).
 * @returns New argument array with hydrated `AttachmentSource` values.
 */
export function hydrateZcaArgs(args: readonly unknown[], depth = 0): unknown[] {
  if (depth > MAX_HYDRATE_DEPTH) {
    return [...args];
  }
  return args.map((item) => hydrateValue(item, depth + 1));
}

/**
 * Recursively normalizes a `zca-js` API return value into a JSON-safe structure:
 * - Converts `bigint` to `string`
 * - Converts `Buffer` and `Uint8Array` to `{ base64: string }`
 * - Converts `Date` to an ISO-8601 string
 * - Strips sensitive session keys (`cookie`, `cookies`, `imei`, `secretKey`, `zpwServiceMap`)
 *
 * @param value Raw value returned by a `zca-js` API call.
 * @param depth Current recursion depth (defaults to `0`).
 * @returns JSON-safe value with sensitive fields removed.
 */
export function normalizeZcaResult(value: unknown, depth = 0): unknown {
  if (value === null || value === undefined) {
    return value;
  }

  if (typeof value === "bigint") {
    return String(value);
  }

  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
    return value;
  }

  if (typeof value === "function" || typeof value === "symbol") {
    return undefined;
  }

  if (Buffer.isBuffer(value)) {
    return { base64: value.toString("base64") };
  }

  if (value instanceof Uint8Array) {
    return {
      base64: Buffer.from(value.buffer, value.byteOffset, value.byteLength).toString("base64"),
    };
  }

  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? null : value.toISOString();
  }

  if (depth >= MAX_NORMALIZE_DEPTH) {
    return null;
  }

  if (Array.isArray(value)) {
    return value.map((item) => normalizeZcaResult(item, depth + 1));
  }

  if (value instanceof Set) {
    return Array.from(value, (item) => normalizeZcaResult(item, depth + 1));
  }

  if (value instanceof Map) {
    const out: Record<string, unknown> = {};
    for (const [rawKey, entryValue] of value.entries()) {
      const key = String(rawKey);
      if (SENSITIVE_RESULT_KEYS_LOWER.has(key.toLowerCase())) {
        continue;
      }
      if (typeof entryValue === "function" || typeof entryValue === "symbol") {
        continue;
      }
      out[key] = normalizeZcaResult(entryValue, depth + 1);
    }
    return out;
  }

  const normalized: Record<string, unknown> = {};
  for (const [key, entryValue] of Object.entries(value)) {
    if (SENSITIVE_RESULT_KEYS_LOWER.has(key.toLowerCase())) {
      continue;
    }
    if (typeof entryValue === "function" || typeof entryValue === "symbol") {
      continue;
    }
    normalized[key] = normalizeZcaResult(entryValue, depth + 1);
  }
  return normalized;
}
