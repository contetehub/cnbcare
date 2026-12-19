# Hướng dẫn triển khai CNB Agent trên Ubuntu

Tài liệu cài đặt và vận hành stack **CNB Agent** trên máy chủ Ubuntu bằng Docker Compose.

## 1. Kiến trúc Docker Compose

Stack mặc định (`infra/docker-compose.yml`) gồm 6 dịch vụ và 1 dịch vụ reverse proxy tùy chọn:

| Dịch vụ | Vai trò |
|---|---|
| `postgres` | PostgreSQL 17 + `pgvector`, cơ sở dữ liệu `cnb_agent` (schema `agent_rt`), bật `--data-checksums` và `scram-sha-256`, volume `pg-data`. |
| `agent-migrate` | Chạy một lần (one-shot): khởi tạo role `agent_rt_app` (`agent db bootstrap-role`) và chạy migration cho các plugin (`agent db migrate-plugins`). |
| `agent` | Binary Rust `agent serve --profile agents/rag`, nội bộ cổng `8088`, volume `agent-home` (`/data`, chứa khóa bí mật và plugin), container `read_only`. |
| `zalo` | Connector Zalo (Rust `zalo-connector` + Bun bridge `zca-js`), nội bộ cổng `8089`, volume `zalo-data` (`/data`). |
| `egress` | Squid proxy nội bộ (`3128`) ghi nhật ký toàn bộ lưu lượng đi ra ngoài của `agent` và `zalo`. |
| `frontend` | Bảng điều khiển TanStack Start chạy trên Bun (`3000`), mặc định bind `127.0.0.1:3010`, quản lý phiên đăng nhập và chuyển tiếp `/agent/...`, `/connectors/...`. |
| `caddy` | Profile `proxy` (`infra/docker-compose.proxy.yml`), reverse proxy TLS duy nhất mở cổng `80/443`, gắn mạng `edge` chỉ nối tới `frontend`. |

## 2. Yêu cầu và khởi chạy nhanh

1. Cài Docker Engine + Docker Compose plugin, `make`, `openssl` và `age` (để mã hóa bản sao lưu).
2. Sinh tệp cấu hình bí mật và khởi chạy từ thư mục gốc repository:

```bash
make infra-secrets   # Tạo infra/.env (mode 600) từ infra/.env.example
make infra-config    # Kiểm tra cú pháp Docker Compose
make up              # Build và khởi chạy toàn bộ stack mặc định
make ps              # Xác nhận postgres, agent, zalo, egress, frontend đều healthy
```

Lần truy cập đầu tiên tại `http://127.0.0.1:3010` sẽ tạo tài khoản quản trị viên cho agent. Khóa mô hình LLM được nhập và mã hóa trực tiếp trên giao diện quản trị. Để nối Zalo, tạo connector `zalo` trong trang Connectors, dán khóa vào `ZALO_CONNECTOR_KEY` trong `infra/.env`, sau đó chạy `docker compose -f infra/docker-compose.yml --env-file infra/.env up -d zalo`.

## 3. Bảo mật mạng: Loopback, Tailscale và Caddy

- **Mặc định an toàn:** mọi cổng publish đều gắn vào `127.0.0.1` (`CONTETE_PG_BIND`, `CONTETE_FRONTEND_BIND`, `CONTETE_PROXY_BIND`). Không đặt `0.0.0.0` cho Postgres hoặc dịch vụ nội bộ trên máy có IP công cộng vì Docker vượt qua luật `ufw`.
- **Truy cập nội bộ qua Tailscale:** đặt `CONTETE_FRONTEND_BIND` (hoặc `CONTETE_PROXY_BIND`) bằng IP Tailscale `100.x.y.z`, cài drop-in `infra/ubuntu/systemd/docker-after-tailscale.conf` vào `/etc/systemd/system/docker.service.d/after-tailscale.conf` để Docker khởi động sau `tailscaled`.
- **Mở truy cập HTTPS qua Caddy:** cấu hình `CONTETE_PROXY_TLS` (`auto` với tên miền thật như `CONTETE_PUBLIC_DOMAIN=agent.example.com` và `CONTETE_PROXY_BIND=0.0.0.0`; `internal` cho CA nội bộ; `off` chỉ qua Tailscale kèm `CONTETE_SESSION_COOKIE_SECURE=false`), sau đó chạy `make up-proxy` (dừng bằng `make down-proxy`).

## 4. Sao lưu và khôi phục `cnb_agent`

- Dữ liệu quan trọng: database `cnb_agent`, tệp `infra/.env` (lưu bản sao ngoại tuyến), volume `agent-home` (khóa mã hóa của agent) và `zalo-data`.
- Thiết lập khóa công khai `CONTETE_BACKUP_AGE_RECIPIENT` (hoặc GPG) trong `/etc/contete-backup.env` (giữ khóa riêng ngoài máy chủ), cài `infra/ubuntu/systemd/contete-backup.{service,timer}` vào `/etc/systemd/system/` và bật timer chạy lúc 02:30 hằng đêm.
- Chạy thủ công và kiểm chứng khôi phục:

```bash
make backup                                            # Dump cnb_agent + globals + agent-home + zalo-data, mã hóa age/gpg
make restore-verify FILE=/var/backups/contete-agent/<tệp>.tar.age
infra/scripts/restore-postgres.sh --restore <tệp>      # Khôi phục sang DB cnb_agent_restored, không ghi đè dữ liệu đang chạy
```
