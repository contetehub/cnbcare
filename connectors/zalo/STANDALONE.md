# Zalo Gateway Độc Lập (Standalone 3-trong-1)

Tài liệu hướng dẫn triển khai `zalo-connector` như một **Zalo Gateway độc lập** không phụ thuộc backend/agent CNB, phục vụ tích hợp trực tiếp với các hệ thống nội bộ hoặc dịch vụ AI (ví dụ: AI Báo giá Tủ điện, hệ thống CRM/ERP nội bộ).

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
| `ZALO_HEADLESS` | Không | `true` | `true` để tắt toàn bộ giao diện quản trị `/ui` và `/v1/admin/ui`. |
| `ZALO_PORT` | Không | `8089` | Cổng loopback trên máy chủ (`127.0.0.1:<ZALO_PORT>`). |
| `ZALO_HOST_SHARED_MEDIA` | Không | `./shared_media` | Thư mục trên host gắn vào `/data/shared_media` của container. |
| `PUBLIC_URL` | Khi dùng webhook | _(rỗng)_ | URL HTTPS công khai trỏ về reverse proxy trước gateway (ví dụ `https://zalo-hook.example.com`). |
| `AGENT_URL` | Không | `http://127.0.0.1:8088` | Địa chỉ agent (tùy chọn nếu chạy cùng hệ sinh thái CNB). |
| `CALLBACK_URL` | Không | `http://127.0.0.1:8089` | Địa chỉ callback nội bộ của gateway. |
| `CONNECTOR_KEY` | Không | _(rỗng)_ | Để trống khi chạy độc lập không nối CNB Agent. |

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

## 3. Cấu hình Shared Volume `/data/shared_media` (Tệp nặng tối đa 50 MB)

Để trao đổi tệp dung lượng lớn (bản vẽ CAD `.dwg`/`.dxf`, hồ sơ PDF kỹ thuật, bảng tính Excel báo giá cho hệ thống **AI Báo giá Tủ điện**, hình ảnh độ phân giải cao...) **tối đa 50 MB** mà **không cần bọc Base64** trong JSON payload:

1. Biến môi trường `ZALO_SHARED_MEDIA_DIR` trong container được cố định tại `/data/shared_media`.
2. Trên host, gắn cùng một thư mục (`ZALO_HOST_SHARED_MEDIA`, mặc định `./shared_media`) vào cả container `zalo` và dịch vụ/AI dùng chung tệp:
   - `zalo` đọc tệp từ `/data/shared_media` khi gửi đi và ghi tệp nhận được từ Zalo vào `/data/shared_media`.
   - Dịch vụ AI/backend đọc trực tiếp tệp từ thư mục gắn chung theo đường dẫn trả về thay vì giải mã Base64, giúp giảm tiêu tốn RAM và tránh giới hạn kích thước HTTP body.
3. Trên máy chủ Linux, đảm bảo thư mục host tương ứng với `ZALO_HOST_SHARED_MEDIA` có quyền đọc/ghi cho user container `zalo` (`UID 10001`, `GID 10001`):

```bash
mkdir -p ./shared_media
chown -R 10001:10001 ./shared_media
```

## 4. Chế độ Headless (`ZALO_HEADLESS=true`) & Internal API

Khi đặt `ZALO_HEADLESS=true`:
- Gateway **tắt hoàn toàn** các tuyến giao diện quản trị `/ui` và `/v1/admin/ui` để thu hẹp bề mặt tấn công.
- Các ứng dụng nội bộ giao tiếp với gateway thông qua nhóm API nội bộ:
  - `/internal/v1/accounts` — liệt kê, thêm, cập nhật hoặc quản lý trạng thái tài khoản (Nick cá nhân, Zalo Bot, Zalo OA).
  - `/internal/v1/send` — gửi tin nhắn văn bản hoặc tệp đính kèm (hỗ trợ tham chiếu tệp trong `ZALO_SHARED_MEDIA_DIR`).
  - `/internal/v1/media/upload` — tải lên hoặc đăng ký media chuẩn bị gửi qua Zalo.
  - `/internal/v1/events` — tiêu thụ/nhận luồng sự kiện tin nhắn và tệp đến từ các kênh Zalo.

### Xác thực Internal API

Mọi yêu cầu tới `/internal/v1/*` bắt buộc gửi kèm header `X-Internal-Secret` khớp với biến môi trường `ZALO_INTERNAL_SECRET` (độ dài tối thiểu **16 ký tự**):

```bash
curl -sS http://127.0.0.1:8089/internal/v1/accounts \
  -H "X-Internal-Secret: ${ZALO_INTERNAL_SECRET}"
```

> Không chuyển tiếp `/internal/v1/*` ra reverse proxy công khai. Chỉ gọi qua `127.0.0.1`, mạng Docker nội bộ hoặc mạng riêng Tailscale đã kiểm soát ACL.

## 5. Cấu hình Webhook Zalo OA (OpenAPI v3)

Để nhận sự kiện tin nhắn, tương tác và tệp đính kèm từ Zalo Official Account:

1. Khai báo `PUBLIC_URL` (HTTPS hợp lệ) cho gateway.
2. Trên reverse proxy phía trước (Nginx, Caddy, Cloudflare Tunnel...), chỉ định tuyến công khai đường dẫn webhook vào `http://127.0.0.1:8089`:
   - `POST /v1/hooks/zalo/oa/<account_id>`
3. Trong trang quản trị Zalo OA Developer, cấu hình Webhook URL:

```text
https://<ten-mien-cua-ban>/v1/hooks/zalo/oa/<account_id>
```

4. **Xác thực chữ ký `X-ZEvent-Signature`**:
   - Mọi request webhook gửi đến `POST /v1/hooks/zalo/oa/<account_id>` đều được `zalo-connector` kiểm tra header `X-ZEvent-Signature` dựa trên OA Secret Key đã mã hóa gắn với `<account_id>`.
   - Yêu cầu thiếu chữ ký hoặc chữ ký không hợp lệ sẽ bị từ chối ngay tại gateway.
   - Đảm bảo reverse proxy giữ nguyên raw request body và header `X-ZEvent-Signature` khi chuyển tiếp về `127.0.0.1:8089`.
