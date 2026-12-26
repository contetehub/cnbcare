# Zalo Gateway Độc Lập (Standalone 3-trong-1)

Tài liệu hướng dẫn triển khai `zalo-connector` như một **Zalo Gateway độc lập**: chạy, nhận và gửi tin không cần agent CNB (riêng việc thêm và sửa tài khoản cần đăng nhập quản trị của agent, xem mục 2), phục vụ tích hợp trực tiếp với các hệ thống nội bộ hoặc dịch vụ AI (ví dụ: AI Báo giá Tủ điện, hệ thống CRM/ERP nội bộ).

## 1. Kiến trúc 3-trong-1

`zalo-connector` (dịch vụ Rust, cổng nội bộ `8089`) hợp nhất 3 kênh Zalo trên cùng một tiến trình và một kho dữ liệu SQLite mã hóa (`/data/zalo.db`):

1. **Nick Zalo cá nhân (`zca-js`)**: Chạy qua Bun bridge nội bộ trên loopback (`127.0.0.1`), hỗ trợ đăng nhập QR và gửi/nhận tin nhắn, hình ảnh, tệp tin.
2. **Zalo Bot**: Giao tiếp qua Zalo Bot API, hỗ trợ long-polling (khi không đặt `PUBLIC_URL`) hoặc webhook.
3. **Zalo OA (OpenAPI v3)**: Hỗ trợ Official Account qua OpenAPI v3, quản lý vòng đời access/refresh token mã hóa trong SQLite và nhận sự kiện thời gian thực qua webhook.

```text
Zalo (Cá nhân / Bot / OA OpenAPI v3)
        |
        v
zalo-connector (:8089, chỉ bind 127.0.0.1:${ZALO_PORT:-8089} trên host)
  |-- SQLite mã hóa  : /data/zalo.db (volume zalo_standalone_data)
  |-- Shared Media   : /data/shared_media (trao đổi tệp tối đa 50 MB, không Base64)
  |-- Bun Bridge     : /app/bridge (zca-js cho nick cá nhân, chạy nội bộ loopback)
  `-- Internal API   : /internal/v1/{accounts,send,media/upload,events}
```

> **Nguyên tắc bảo mật mạng**: `docker-compose.standalone.yml` chỉ mở cổng trên địa chỉ loopback `127.0.0.1:${ZALO_PORT:-8089}:8089`, tuyệt đối không mở ra `0.0.0.0`. Chỉ public tuyến webhook cần thiết qua reverse proxy HTTPS hoặc Tailscale/tunnel.

## 2. Khởi chạy nhanh

Chuẩn bị biến môi trường (trong shell hoặc tệp `.env` nằm cùng thư mục — **không commit `.env` lên Git**):

| Biến môi trường | Bắt buộc | Mặc định | Ý nghĩa |
|---|---|---|---|
| `ZALO_SECRET_KEY` | Có | — | Khóa mã hóa token/phiên đăng nhập trong `/data/zalo.db`. Mất khóa này sẽ phải cấu hình lại tài khoản. |
| `ZALO_INTERNAL_SECRET` | Có | — | Khóa xác thực cho cổng nội bộ `/internal/v1/*` (**tối thiểu 16 ký tự**). |
| `ZALO_HEADLESS` | Không | `true` | `true` để tắt trang quản trị `/ui` và `/v1/admin/ui`. API quản trị `/v1/plugins/zalo/*` vẫn còn và luôn đòi đăng nhập quản trị viên của agent. |
| `ZALO_PORT` | Không | `8089` | Cổng loopback trên máy chủ (`127.0.0.1:<ZALO_PORT>`). |
| `ZALO_HOST_SHARED_MEDIA` | Không | `./shared_media` | Thư mục trên host gắn vào `/data/shared_media` của container. |
| `PUBLIC_URL` | Khi Zalo Bot dùng webhook | _(rỗng)_ | URL HTTPS công khai trỏ về reverse proxy trước gateway (ví dụ `https://zalo-hook.example.com`). Chỉ Zalo Bot dùng biến này; Zalo OA không đọc nó. |
| `AGENT_URL` | Không | `http://127.0.0.1:8088` | Địa chỉ agent, nhìn từ trong container. Giá trị mặc định trỏ về chính container, nên khi nối agent phải đặt địa chỉ container gọi tới được. |
| `CALLBACK_URL` | Không | `http://127.0.0.1:8089` | Địa chỉ gateway mà agent gọi lại; khi nối agent phải đặt địa chỉ agent gọi tới được. |
| `CONNECTOR_KEY` | Không | _(rỗng)_ | Để trống khi chạy độc lập không nối CNB Agent; khi đó gateway không xếp tin vào hộp chờ gửi agent. |
| `ZALO_INBOUND_MEDIA_MAX_MB` | Không | `25` | Dung lượng tối đa mỗi tệp khách gửi tới OA được tải về (1-50 MB). Tệp lớn hơn bị bỏ qua, tin nhắn vẫn được nhận. |
| `ZALO_SHARED_MEDIA_KEEP_DAYS` | Không | `7` | Số ngày giữ tệp gateway đã ghi vào `inbound/` và `uploads/` của thư mục dùng chung (1-3650); dọn mỗi giờ. |
| `ZALO_OA_WEBHOOK_MAX_AGE_S` | Không | `3600` | Webhook OA cũ hơn số giây này bị từ chối (60-86400). |
| `ZALO_OUTBOX_MAX_AGE_DAYS` | Không | `7` | Khi nối agent: số ngày tối đa một dòng nằm trong hộp chờ (1-365). |
| `ZALO_OUTBOX_MAX_ROWS` | Không | `10000` | Khi nối agent: số dòng tối đa của hộp chờ (100-1000000); vượt thì bỏ dòng cũ nhất. |

> **Chạy ngoài Docker**: đặt `ZALO_BIND_ADDR=127.0.0.1`, vì mặc định `0.0.0.0` mở cổng ra mọi card mạng của máy. Trong container phải giữ `0.0.0.0` (compose không chuyển tiếp biến này), nếu không cổng ánh xạ ra host sẽ không trả lời. Địa chỉ khác không trả lời trên `127.0.0.1` sẽ làm hỏng kênh nick cá nhân và lệnh kiểm tra sức khỏe mặc định.

Khởi chạy container từ thư mục `connectors/zalo`:

```bash
# Ví dụ đặt biến môi trường bằng giá trị ngẫu nhiên do bạn tự sinh (không dùng lại giá trị mẫu)
export ZALO_SECRET_KEY="<thay-bang-chuoi-ngau-nhien-manh>"
export ZALO_INTERNAL_SECRET="<thay-bang-chuoi-ngau-nhien-toi-thieu-16-ky-tu>"
export ZALO_HEADLESS=true

docker compose -f docker-compose.standalone.yml up -d --build
```

Kiểm tra trạng thái sức khỏe container:

```bash
docker compose -f docker-compose.standalone.yml ps
```

Container tự kiểm tra bằng lệnh `zalo-connector healthcheck` mỗi 15 giây.

### Thêm tài khoản

Gateway không có đăng nhập riêng: thêm tài khoản, quét QR và nhập khóa OA đều cần đăng nhập quản trị viên do agent tại `AGENT_URL` xác nhận. Không có agent thì API quản trị trả lỗi 503, và API nội bộ không thêm được tài khoản. Vì vậy lần cấu hình đầu cần đặt `AGENT_URL` tới một agent đang chạy (kèm `ZALO_HEADLESS=false` nếu dùng trang quản trị). Tài khoản được lưu trong `/data/zalo.db`; sau đó có thể tắt agent, miễn là giữ nguyên volume và `ZALO_SECRET_KEY`.

### Khi có nối agent CNB

Khi đặt `CONNECTOR_KEY`, kênh nick cá nhân (quét QR) và kênh Zalo OA đăng ký với agent ở trạng thái chờ gán vai: agent không trả lời cho tới khi quản trị viên gán vai cho tài khoản trên trang "Tài khoản Zalo". Kênh Zalo Bot không qua bước này.

## 3. Cấu hình Shared Volume `/data/shared_media` (Tệp nặng tối đa 50 MB)

Để trao đổi tệp dung lượng lớn (bản vẽ CAD `.dwg`/`.dxf`, hồ sơ PDF kỹ thuật, bảng tính Excel báo giá cho hệ thống **AI Báo giá Tủ điện**, hình ảnh độ phân giải cao...) **tối đa 50 MB** mà **không cần bọc Base64** trong JSON payload:

1. Biến môi trường `ZALO_SHARED_MEDIA_DIR` trong container được cố định tại `/data/shared_media`.
2. Trên host, gắn cùng một thư mục (`ZALO_HOST_SHARED_MEDIA`, mặc định `./shared_media`) vào cả container `zalo` và dịch vụ/AI dùng chung tệp:
   - `zalo` đọc tệp từ `/data/shared_media` khi gửi đi; tệp khách gửi tới Zalo OA được ghi vào `/data/shared_media/inbound`. Chỉ tải tệp của tin mà tài khoản được phép trả lời: người gửi ngoài danh sách cho phép thì tệp không được tải. Gateway tự xóa tệp do chính nó ghi trong `inbound/` và `uploads/` sau `ZALO_SHARED_MEDIA_KEEP_DAYS` ngày (mặc định 7), nên cần giữ lâu hơn thì chép ra nơi khác. Tệp do dịch vụ khác đặt vào không bị đụng tới.
   - Dịch vụ AI/backend đọc trực tiếp tệp từ thư mục gắn chung theo đường dẫn trả về thay vì giải mã Base64, giúp giảm tiêu tốn RAM và tránh giới hạn kích thước HTTP body.
3. Trên máy chủ Linux, đảm bảo thư mục host tương ứng với `ZALO_HOST_SHARED_MEDIA` có quyền đọc/ghi cho user container `zalo` (`UID 10001`, `GID 10001`):

```bash
mkdir -p ./shared_media
chown -R 10001:10001 ./shared_media
```

## 4. Chế độ Headless (`ZALO_HEADLESS=true`) & Internal API

Khi đặt `ZALO_HEADLESS=true`:
- Gateway **tắt** hai tuyến trang quản trị `/ui` và `/v1/admin/ui`. API quản trị `/v1/plugins/zalo/*` vẫn chạy, chỉ nhận quản trị viên đã đăng nhập agent.
- Các ứng dụng nội bộ giao tiếp với gateway thông qua nhóm API nội bộ (chỉ bật khi có `ZALO_INTERNAL_SECRET`, không phụ thuộc `ZALO_HEADLESS`):
  - `GET /internal/v1/accounts` — liệt kê tài khoản: mã, kênh, loại, tên hiển thị, đang bật, đang chạy. Chỉ đọc.
  - `POST /internal/v1/send` — gửi văn bản hoặc tối đa 5 tệp đính kèm (`file_paths` tham chiếu tệp trong `ZALO_SHARED_MEDIA_DIR`). Zalo Bot chỉ gửi được văn bản. Tuyến này gửi thẳng ra Zalo, không qua bước gán vai của agent. Mỗi lần gửi ghi một dòng log (tài khoản, đích, kết quả; không ghi nội dung); khi bật cùng lúc với `CONNECTOR_KEY`, gateway ghi một cảnh báo lúc khởi động.
  - `POST /internal/v1/media/upload` — tải một tệp vào thư mục dùng chung để gửi sau: thân request là nội dung tệp (tối đa 50 MB), tên tệp đặt ở `?filename=` hoặc header `X-Filename`.
  - `GET /internal/v1/events` — đọc các sự kiện gần đây (lọc bằng `account_id`, `kind`; `limit` mặc định 50, tối đa 200). Đây là bộ đệm trong RAM, mất khi khởi động lại, không phải hàng đợi bền; ứng dụng phải tự hỏi định kỳ.

### Xác thực Internal API

Mọi yêu cầu tới `/internal/v1/*` bắt buộc gửi kèm header `X-Internal-Secret` khớp với biến môi trường `ZALO_INTERNAL_SECRET` (độ dài tối thiểu **16 ký tự**):

```bash
curl -sS http://127.0.0.1:8089/internal/v1/accounts \
  -H "X-Internal-Secret: ${ZALO_INTERNAL_SECRET}"
```

> Không chuyển tiếp `/internal/v1/*` ra reverse proxy công khai. Chỉ gọi qua `127.0.0.1`, mạng Docker nội bộ hoặc mạng riêng Tailscale đã kiểm soát ACL.

## 5. Cấu hình Webhook Zalo OA (OpenAPI v3)

Để nhận sự kiện tin nhắn, tương tác và tệp đính kèm từ Zalo Official Account:

1. Chuẩn bị một địa chỉ HTTPS công khai trỏ về gateway (không cần đặt `PUBLIC_URL` cho Zalo OA).
2. Trên reverse proxy phía trước (Nginx, Caddy, Cloudflare Tunnel...), chỉ định tuyến công khai đường dẫn webhook vào `http://127.0.0.1:<ZALO_PORT>` (mặc định `8089`):
   - `POST /v1/hooks/zalo/oa/<account_id>`
3. Trong trang quản trị Zalo OA Developer, cấu hình Webhook URL:

```text
https://<ten-mien-cua-ban>/v1/hooks/zalo/oa/<account_id>
```

4. **Xác thực chữ ký `X-ZEvent-Signature`**:
   - Mọi request webhook gửi đến `POST /v1/hooks/zalo/oa/<account_id>` đều được `zalo-connector` kiểm tra header `X-ZEvent-Signature` dựa trên OA Secret Key đã mã hóa gắn với `<account_id>`.
   - Yêu cầu thiếu chữ ký hoặc chữ ký không hợp lệ sẽ bị từ chối ngay tại gateway.
   - Đảm bảo reverse proxy giữ nguyên raw request body và header `X-ZEvent-Signature` khi chuyển tiếp về gateway.

5. **Thời gian và tin trùng**:
   - Sau khi chữ ký đúng, webhook cũ hơn `ZALO_OA_WEBHOOK_MAX_AGE_S` (mặc định 1 giờ) hoặc đề giờ quá 5 phút trong tương lai bị từ chối. Đồng hồ máy chủ phải đúng giờ.
   - Tin đã nhận được nhớ 25 giờ trong `/data/zalo.db`, kể cả qua khởi động lại; bản gửi trùng không được xử lý lần nữa.
   - Nếu chưa lưu được tin, gateway trả lỗi 503 và chưa coi là đã nhận, để Zalo có thể gửi lại.
