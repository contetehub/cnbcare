//! Offline demo behavior while no real GHTK token is configured.
//!
//! Computes approximate fees by region/weight, generates `S1.DEMO.<partner_id>` tracking codes,
//! and renders a valid pure-Rust A6 PDF shipping label.

use std::fmt::Write as _;

use crm_hub_types::{
    HubGhtkEstimateResult, HubGhtkFeeExtra, HubGhtkPickup, HubGhtkShipment, HubGhtkTransport,
};

/// Prefix of every demo tracking code generated when no GHTK token is stored.
pub const DEMO_TRACKING_PREFIX: &str = "S1.DEMO.";

/// Whether `code` is a local demo shipment label rather than a live GHTK label.
pub fn is_demo_code(code: &str) -> bool {
    code.starts_with(DEMO_TRACKING_PREFIX)
}

/// Deterministic demo tracking code for a clinic `partner_id`.
pub fn tracking_code(partner_id: &str) -> String {
    format!("{DEMO_TRACKING_PREFIX}{partner_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Region {
    North,
    Central,
    South,
}

/// Estimate shipping fee in VND by province/region, weight (grams), declared value, and transport.
pub fn estimate_fee(
    pick_province: &str,
    dest_province: &str,
    weight_grams: i32,
    value_vnd: i64,
    transport: HubGhtkTransport,
) -> HubGhtkEstimateResult {
    let pick_norm = normalize_province(pick_province);
    let dest_norm = normalize_province(dest_province);
    let same_province = !pick_norm.is_empty() && pick_norm == dest_norm;

    let extra_steps = i64::from((weight_grams - 500).max(0) + 499) / 500;
    let (base, per_step) = if same_province {
        (22_000_i64, 2_500_i64)
    } else if classify_region(&pick_norm) == classify_region(&dest_norm) {
        (30_000_i64, 4_000_i64)
    } else {
        (35_000_i64, 5_000_i64)
    };

    let fly_surcharge = match transport {
        HubGhtkTransport::Road => 0,
        HubGhtkTransport::Fly if same_province => 5_000,
        HubGhtkTransport::Fly => 12_000 + extra_steps * 3_000,
    };

    let fee_vnd = base + extra_steps * per_step + fly_surcharge;
    let insurance_fee_vnd = if value_vnd > 1_000_000 {
        let raw = value_vnd / 200; // 0.5%
        ((raw + 500) / 1_000 * 1_000).max(5_000)
    } else {
        0
    };

    let mut extras = Vec::new();
    if weight_grams > 20_000 {
        extras.push(HubGhtkFeeExtra {
            name: "Phụ phí kiện nặng (>20kg)".to_string(),
            amount_vnd: 25_000,
        });
    }

    HubGhtkEstimateResult {
        deliverable: true,
        fee_vnd,
        insurance_fee_vnd,
        extras,
        transport,
    }
}

/// Render a valid A6 portrait PDF (PDF 1.4) label using pure Rust and built-in Helvetica fonts.
pub fn label_pdf(shipment: &HubGhtkShipment, pickup: &HubGhtkPickup) -> Vec<u8> {
    let code = shipment
        .tracking_code
        .as_deref()
        .unwrap_or(&shipment.partner_id);
    let sender_name = if pickup.pick_name.trim().is_empty() {
        "Pema Clinic"
    } else {
        pickup.pick_name.trim()
    };
    let sender_tel = pickup.pick_tel.trim();
    let sender_addr = join_non_empty(&[
        pickup.pick_address.as_str(),
        pickup.pick_ward.as_str(),
        pickup.pick_district.as_str(),
        pickup.pick_province.as_str(),
    ]);

    let transport_str = match shipment.transport {
        HubGhtkTransport::Road => "DUONG BO (ROAD)",
        HubGhtkTransport::Fly => "DUONG BAY (FLY)",
    };
    let fee_str = shipment
        .fee_vnd
        .map(format_vnd)
        .unwrap_or_else(|| "0 VND".to_string());
    let cod_str = format_vnd(shipment.cod_vnd);

    let mut stream = String::with_capacity(2048);

    // Outer frame & header bar on A6 (298 x 420 pt).
    let _ = writeln!(stream, "0.8 w 12 12 274 396 re S");
    let _ = writeln!(stream, "0.08 0.45 0.25 rg 12 372 274 36 re f");
    let _ = writeln!(stream, "1 1 1 rg");
    write_text(&mut stream, "F2", 12, 22, 386, "GHTK - PHIEU GUI HANG (DEMO)");

    // Reset stroke/fill to black.
    let _ = writeln!(stream, "0 0 0 rg 0 0 0 RG");

    // Tracking & partner codes.
    write_text(&mut stream, "F2", 11, 22, 352, &format!("Ma van don: {code}"));
    write_text(
        &mut stream,
        "F1",
        9,
        22,
        338,
        &format!("Ma don: {}", shipment.partner_id),
    );

    // Decorative vector barcode derived deterministically from tracking code bytes.
    let mut x = 22.0_f32;
    for (idx, byte) in code.bytes().chain(shipment.partner_id.bytes()).take(34).enumerate() {
        let bar_w = if (byte as usize + idx) % 3 == 0 { 2.4 } else { 1.3 };
        let gap = if byte % 2 == 0 { 2.0 } else { 1.4 };
        if x + bar_w > 274.0 {
            break;
        }
        let _ = writeln!(stream, "{x:.1} 302 {bar_w:.1} 28 re f");
        x += bar_w + gap;
    }

    // Divider line.
    let _ = writeln!(stream, "0.5 w 18 294 m 280 294 l S");

    // Sender block.
    write_text(&mut stream, "F2", 9, 22, 280, "NGUOI GUI:");
    write_text(
        &mut stream,
        "F1",
        9,
        22,
        266,
        &format!("{sender_name}  {sender_tel}"),
    );
    let mut y = 253_i32;
    for line in wrap_ascii(&sender_addr, 46).into_iter().take(2) {
        write_text(&mut stream, "F1", 8, 22, y, &line);
        y -= 11;
    }

    // Divider line.
    let _ = writeln!(stream, "0.5 w 18 226 m 280 226 l S");

    // Recipient block.
    write_text(&mut stream, "F2", 9, 22, 212, "NGUOI NHAN:");
    write_text(
        &mut stream,
        "F2",
        10,
        22,
        197,
        &format!("{} - {}", shipment.recipient_name, shipment.recipient_tel),
    );
    let mut ry = 183_i32;
    for line in wrap_ascii(&shipment.recipient_address, 44)
        .into_iter()
        .take(3)
    {
        write_text(&mut stream, "F1", 8, 22, ry, &line);
        ry -= 11;
    }

    // Divider line.
    let _ = writeln!(stream, "0.5 w 18 144 m 280 144 l S");

    // Parcel summary block.
    write_text(
        &mut stream,
        "F1",
        9,
        22,
        128,
        &format!("Khoi luong: {} g   |   {}", shipment.weight_grams, transport_str),
    );
    write_text(&mut stream, "F2", 11, 22, 108, &format!("Thu ho (COD): {cod_str}"));
    write_text(&mut stream, "F1", 9, 22, 92, &format!("Phi van chuyen: {fee_str}"));

    if !shipment.note.trim().is_empty() {
        write_text(&mut stream, "F2", 8, 22, 74, "Ghi chu:");
        let mut ny = 62_i32;
        for line in wrap_ascii(&shipment.note, 46).into_iter().take(2) {
            write_text(&mut stream, "F1", 8, 22, ny, &line);
            ny -= 10;
        }
    }

    write_text(
        &mut stream,
        "F1",
        7,
        22,
        24,
        "Nhan thu nghiem (Demo) - Chua ket noi token GHTK that",
    );

    build_pdf_document(stream.as_bytes())
}

fn build_pdf_document(content_stream: &[u8]) -> Vec<u8> {
    let mut pdf = Vec::with_capacity(content_stream.len() + 1024);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(6);

    // 1: Catalog
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    // 3: Page (A6 portrait: 298 x 420 pt)
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 298 420] /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>\nendobj\n",
    );

    // 4: Helvetica
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );

    // 5: Helvetica-Bold
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n",
    );

    // 6: Content stream
    offsets.push(pdf.len());
    let header = format!(
        "6 0 obj\n<< /Length {} >>\nstream\n",
        content_stream.len()
    );
    pdf.extend_from_slice(header.as_bytes());
    pdf.extend_from_slice(content_stream);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    // Cross-reference table
    let xref_offset = pdf.len();
    let count = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        )
        .as_bytes(),
    );

    pdf
}

fn write_text(out: &mut String, font: &str, size: i32, x: i32, y: i32, text: &str) {
    let escaped = pdf_escape(&to_ascii_vietnamese(text));
    let _ = writeln!(out, "BT /{font} {size} Tf {x} {y} Td ({escaped}) Tj ET");
}

fn pdf_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if !ch.is_ascii() || ch.is_ascii_control() {
            out.push(' ');
            continue;
        }
        match ch {
            '\\' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn wrap_ascii(text: &str, max_chars: usize) -> Vec<String> {
    let ascii = to_ascii_vietnamese(text);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in ascii.split_whitespace() {
        if current.is_empty() {
            current.push_str(word);
        } else if current.len() + 1 + word.len() <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn join_non_empty(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_vnd(amount: i64) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 6);
    out.push_str(sign);
    for (idx, ch) in digits.chars().enumerate() {
        let remaining = digits.len() - idx;
        if idx > 0 && remaining % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out.push_str(" VND");
    out
}

fn normalize_province(raw: &str) -> String {
    let ascii = to_ascii_vietnamese(raw).to_ascii_lowercase();
    let mut cleaned = ascii
        .replace("thanh pho", "")
        .replace("tp.", "")
        .replace("tp ", "")
        .replace("tinh", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned == "hcm" || cleaned == "tphcm" || cleaned == "sai gon" {
        cleaned = "ho chi minh".to_string();
    } else if cleaned == "hn" {
        cleaned = "ha noi".to_string();
    } else if cleaned == "dn" {
        cleaned = "da nang".to_string();
    }
    cleaned
}

fn classify_region(norm_province: &str) -> Region {
    const NORTH: &[&str] = &[
        "ha noi",
        "hai phong",
        "quang ninh",
        "bac ninh",
        "bac giang",
        "hai duong",
        "hung yen",
        "ha nam",
        "nam dinh",
        "ninh binh",
        "thai binh",
        "vinh phuc",
        "phu tho",
        "thai nguyen",
        "lang son",
        "cao bang",
        "bac kan",
        "tuyen quang",
        "ha giang",
        "lao cai",
        "yen bai",
        "hoa binh",
        "son la",
        "dien bien",
        "lai chau",
    ];
    const CENTRAL: &[&str] = &[
        "thanh hoa",
        "nghe an",
        "ha tinh",
        "quang binh",
        "quang tri",
        "thua thien hue",
        "hue",
        "da nang",
        "quang nam",
        "quang ngai",
        "binh dinh",
        "phu yen",
        "khanh hoa",
        "ninh thuan",
        "binh thuan",
        "kon tum",
        "gia lai",
        "dak lak",
        "dak nong",
        "lam dong",
    ];
    if NORTH.iter().any(|p| norm_province.contains(p)) {
        Region::North
    } else if CENTRAL.iter().any(|p| norm_province.contains(p)) {
        Region::Central
    } else {
        Region::South
    }
}

fn to_ascii_vietnamese(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
            | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ'
            | 'Ẩ' | 'Ẫ' | 'Ậ' => 'A',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => 'e',
            'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' => 'E',
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' => 'I',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
            | 'ở' | 'ỡ' | 'ợ' => 'o',
            'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ'
            | 'Ở' | 'Ỡ' | 'Ợ' => 'O',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => 'u',
            'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' => 'U',
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' => 'Y',
            'đ' => 'd',
            'Đ' => 'D',
            other => other,
        };
        out.push(mapped);
    }
    out
}
