use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hub_proto::{HubError, HubResult, Photo, PhotoQuery};
use hub_store::{HubStore, StoredAccount};
use url::Url;
use uuid::Uuid;

use crate::client::PancakeClient;
use crate::normalize::sha256_hex;

pub(crate) const MAX_PUSH_PHOTO_BYTES: usize = 450 * 1024;
const MAX_FETCH_PHOTO_BYTES: usize = 10 * 1024 * 1024;
const MAX_REDIRECTS: usize = 4;
const MAX_IMAGE_INDEX: usize = 30;

pub(crate) fn detect_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 12 && &bytes[4..12] == b"ftypavif" {
        return Some("image/avif");
    }
    None
}

pub(crate) fn normalize_mime(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/webp" => Some("image/webp"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

pub(crate) fn decode_and_validate_photo(
    data_base64: &str,
    declared_mime: Option<&str>,
) -> HubResult<(&'static str, Vec<u8>)> {
    let bytes = hub_proto::decode_base64(data_base64)?;
    if bytes.len() > MAX_PUSH_PHOTO_BYTES {
        return Err(HubError::new(
            413,
            "TOO_LARGE",
            "Ảnh vượt quá giới hạn 450 KB.",
        ));
    }
    let detected = detect_mime(&bytes).ok_or_else(|| {
        HubError::new(
            400,
            "FORMAT",
            "Dữ liệu ảnh không đúng định dạng PNG, JPEG, WebP hoặc GIF.",
        )
    })?;
    if detected == "image/avif" {
        return Err(HubError::new(
            400,
            "FORMAT",
            "Chỉ hỗ trợ tải lên ảnh PNG, JPEG, WebP hoặc GIF.",
        ));
    }
    if let Some(raw_mime) = declared_mime.filter(|s| !s.trim().is_empty()) {
        let Some(expected) = normalize_mime(raw_mime) else {
            return Err(HubError::new(
                400,
                "FORMAT",
                "Định dạng MIME ảnh không được hỗ trợ.",
            ));
        };
        if expected != detected {
            return Err(HubError::new(
                400,
                "FORMAT",
                "Định dạng ảnh thực tế không khớp với MIME khai báo.",
            ));
        }
    }
    Ok((detected, bytes))
}

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let oct = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Shared address space / CGNAT (100.64.0.0/10, includes Tailscale).
        || (oct[0] == 100 && (oct[1] & 0xc0) == 64)
        // IETF protocol assignments (192.0.0.0/24).
        || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0)
        // Benchmarking (198.18.0.0/15).
        || (oct[0] == 198 && matches!(oct[1], 18 | 19))
        // Reserved (240.0.0.0/4).
        || oct[0] >= 240
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let seg = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local (fc00::/7).
        || (seg[0] & 0xfe00) == 0xfc00
        // Link-local (fe80::/10).
        || (seg[0] & 0xffc0) == 0xfe80
        // Deprecated site-local (fec0::/10).
        || (seg[0] & 0xffc0) == 0xfec0
        // Documentation (2001:db8::/32).
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

/// Security invariant: only public HTTPS URLs on port 443 with no embedded credentials or private DNS targets.
async fn validate_remote_photo_url(url: &Url) -> HubResult<()> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(HubError::new(
            403,
            "CDN",
            "Chỉ chấp nhận địa chỉ ảnh HTTPS công khai.",
        ));
    }
    if url.port().is_some() {
        return Err(HubError::new(
            403,
            "CDN",
            "Không chấp nhận cổng tùy chỉnh khi tải ảnh.",
        ));
    }
    let forbidden_param = url.query_pairs().any(|(k, _)| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "page_access_token" | "access_token" | "authorization"
        )
    });
    if forbidden_param {
        return Err(HubError::new(
            403,
            "CDN",
            "Địa chỉ ảnh chứa tham số xác thực không hợp lệ.",
        ));
    }

    let host = url
        .host_str()
        .ok_or_else(|| HubError::new(403, "CDN", "Địa chỉ ảnh thiếu tên miền."))?;
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    if host_lower.is_empty()
        || host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(HubError::new(
            403,
            "CDN",
            "Không cho phép tải ảnh từ máy chủ nội bộ.",
        ));
    }

    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(HubError::new(
                403,
                "CDN",
                "Không cho phép tải ảnh từ địa chỉ IP nội bộ.",
            ));
        }
        return Ok(());
    }

    let resolved = tokio::net::lookup_host((host_lower.as_str(), 443))
        .await
        .map_err(|_| {
            HubError::new(
                502,
                "CDN",
                "Không phân giải được tên miền máy chủ ảnh.",
            )
        })?;
    let mut count = 0usize;
    for addr in resolved {
        count += 1;
        if is_forbidden_ip(addr.ip()) {
            return Err(HubError::new(
                403,
                "CDN",
                "Không cho phép tải ảnh từ dải IP nội bộ.",
            ));
        }
    }
    if count == 0 {
        return Err(HubError::new(
            502,
            "CDN",
            "Không tìm thấy địa chỉ IP cho máy chủ ảnh.",
        ));
    }
    Ok(())
}

pub(crate) async fn fetch_photo(
    store: &HubStore,
    client: &PancakeClient,
    account: &StoredAccount,
    q: &PhotoQuery,
) -> HubResult<Photo> {
    if account.account_key != q.k {
        return Err(HubError::new(
            403,
            "ACCOUNT",
            "Tài khoản không khớp với yêu cầu tải ảnh.",
        ));
    }

    if let Some(raw_uuid) = q.r#ref.strip_prefix("blob:") {
        let uuid = Uuid::parse_str(raw_uuid.trim())
            .map_err(|_| HubError::not_found("Không tìm thấy ảnh đã lưu."))?;
        let Some((owner_key, mime, bytes)) = store.get_media(uuid).await? else {
            return Err(HubError::not_found("Ảnh đã lưu không tồn tại."));
        };
        if owner_key != q.k {
            return Err(HubError::new(
                403,
                "ACCOUNT",
                "Ảnh không thuộc tài khoản đã chọn.",
            ));
        }
        return Ok(Photo { mime, bytes });
    }

    if q.index >= MAX_IMAGE_INDEX {
        return Err(HubError::not_found("Chỉ số ảnh không hợp lệ."));
    }

    let messages = store.list_messages(&q.k, &q.id, 500).await?;
    let msg = messages
        .iter()
        .find(|m| m.id == q.mid)
        .ok_or_else(|| HubError::not_found("Không tìm thấy tin nhắn chứa ảnh."))?;
    let stored_ref = msg
        .images
        .get(q.index)
        .ok_or_else(|| HubError::not_found("Vui lòng cập nhật hội thoại."))?;

    if let Some(raw_uuid) = stored_ref.strip_prefix("blob:") {
        if q.r#ref != *stored_ref && !q.r#ref.eq_ignore_ascii_case(&sha256_hex(stored_ref)) {
            return Err(HubError::not_found("Vui lòng cập nhật hội thoại."));
        }
        let uuid = Uuid::parse_str(raw_uuid.trim())
            .map_err(|_| HubError::not_found("Không tìm thấy ảnh đã lưu."))?;
        let Some((owner_key, mime, bytes)) = store.get_media(uuid).await? else {
            return Err(HubError::not_found("Ảnh đã lưu không tồn tại."));
        };
        if owner_key != q.k {
            return Err(HubError::new(
                403,
                "ACCOUNT",
                "Ảnh không thuộc tài khoản đã chọn.",
            ));
        }
        return Ok(Photo { mime, bytes });
    }

    let ref_matches =
        q.r#ref == *stored_ref || q.r#ref.eq_ignore_ascii_case(&sha256_hex(stored_ref));
    if !ref_matches {
        return Err(HubError::not_found("Vui lòng cập nhật hội thoại."));
    }

    let mut current_url = Url::parse(stored_ref)
        .map_err(|_| HubError::invalid("Địa chỉ ảnh trong tin nhắn không hợp lệ."))?;

    for _ in 0..=MAX_REDIRECTS {
        validate_remote_photo_url(&current_url).await?;
        let resp = client
            .http()
            .get(current_url.clone())
            .header(
                "Accept",
                "image/jpeg,image/png,image/webp,image/gif,image/avif",
            )
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, "remote photo download failed");
                HubError::unavailable("Không tải được ảnh từ máy chủ CDN.")
            })?;

        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| HubError::new(422, "CDN", "Chuyển hướng ảnh không hợp lệ."))?;
            current_url = current_url
                .join(loc)
                .map_err(|_| HubError::new(422, "CDN", "Địa chỉ chuyển hướng ảnh không hợp lệ."))?;
            continue;
        }
        if !status.is_success() {
            return Err(HubError::new(
                422,
                "FORMAT",
                "Ảnh không hợp lệ hoặc đã hết hạn.",
            ));
        }
        if resp
            .content_length()
            .is_some_and(|len| len as usize > MAX_FETCH_PHOTO_BYTES)
        {
            return Err(HubError::new(
                413,
                "TOO_LARGE",
                "Ảnh tải về vượt quá giới hạn kích thước cho phép.",
            ));
        }
        let raw = resp.bytes().await.map_err(|e| {
            tracing::warn!(%e, "reading remote photo bytes failed");
            HubError::unavailable("Không đọc được dữ liệu ảnh từ CDN.")
        })?;
        if raw.len() > MAX_FETCH_PHOTO_BYTES {
            return Err(HubError::new(
                413,
                "TOO_LARGE",
                "Ảnh tải về vượt quá giới hạn kích thước cho phép.",
            ));
        }
        let mime = detect_mime(&raw).ok_or_else(|| {
            HubError::new(422, "FORMAT", "Ảnh không hợp lệ hoặc đã hết hạn.")
        })?;
        return Ok(Photo {
            mime: mime.to_string(),
            bytes: raw.to_vec(),
        });
    }

    Err(HubError::new(
        422,
        "CDN",
        "Quá số lần chuyển hướng cho phép khi tải ảnh.",
    ))
}
