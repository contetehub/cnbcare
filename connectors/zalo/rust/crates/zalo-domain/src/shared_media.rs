//! Safe resolution and atomic persistence for shared media files (up to 50 MiB).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum allowed size for a shared media file (50 MiB).
pub const MAX_SHARED_MEDIA_BYTES: u64 = 50 * 1024 * 1024;

const DEFAULT_SUBDIR: &str = "uploads";
const DEFAULT_FILENAME: &str = "file";
const MAX_FILENAME_BYTES: usize = 128;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSharedFile {
    pub full_path: PathBuf,
    pub rel_path: String,
    pub filename: String,
    pub size_bytes: u64,
    pub mime_type: String,
}

/// Resolve and validate an existing file inside `shared_dir`.
///
/// Guards against empty/NUL paths, path traversal, symlink escape, non-files,
/// empty files (0 bytes), and files larger than [`MAX_SHARED_MEDIA_BYTES`].
pub fn resolve_shared_media_path(
    shared_dir: &Path,
    requested_path: &str,
    filename_override: Option<&str>,
    mime_override: Option<&str>,
) -> Result<ResolvedSharedFile, String> {
    if requested_path.contains('\0') {
        return Err("requested_path must not contain NUL byte".to_string());
    }
    let trimmed = requested_path.trim();
    if trimmed.is_empty() {
        return Err("requested_path must not be empty".to_string());
    }

    fs::create_dir_all(shared_dir)
        .map_err(|e| format!("failed to ensure shared_dir: {e}"))?;
    let root = fs::canonicalize(shared_dir)
        .map_err(|e| format!("failed to canonicalize shared_dir: {e}"))?;

    let req_path = Path::new(trimmed);
    let candidate = if req_path.is_absolute() {
        req_path.to_path_buf()
    } else {
        join_base_for_canonicalize(&root).join(req_path)
    };

    let full_path = fs::canonicalize(&candidate)
        .map_err(|e| format!("failed to resolve shared media path: {e}"))?;

    if full_path == root || !full_path.starts_with(&root) {
        return Err("requested_path escapes shared media directory".to_string());
    }

    let metadata = fs::metadata(&full_path)
        .map_err(|e| format!("failed to read shared media metadata: {e}"))?;
    if !metadata.is_file() {
        return Err("resolved shared media path is not a regular file".to_string());
    }

    let size_bytes = metadata.len();
    if size_bytes == 0 {
        return Err("shared media file is empty (0 bytes)".to_string());
    }
    if size_bytes > MAX_SHARED_MEDIA_BYTES {
        return Err(format!(
            "shared media file exceeds maximum allowed size ({size_bytes} > {MAX_SHARED_MEDIA_BYTES} bytes)"
        ));
    }

    let rel = full_path
        .strip_prefix(&root)
        .map_err(|e| format!("failed to compute relative shared media path: {e}"))?;
    let rel_path = rel.to_string_lossy().replace('\\', "/");

    let filename = filename_override
        .and_then(sanitize_filename)
        .or_else(|| {
            full_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .and_then(|n| sanitize_filename(&n))
        })
        .unwrap_or_else(|| DEFAULT_FILENAME.to_string());

    let mime_type = resolve_mime_type(mime_override, &filename, &full_path);

    Ok(ResolvedSharedFile {
        full_path,
        rel_path,
        filename,
        size_bytes,
        mime_type,
    })
}

/// Atomically persist `data` (1 byte..=50 MiB) into `<shared_dir>/<subdir>/<ts_ms>-<sha256_12>-<safe_name>`.
///
/// Writes to a temporary `.tmp-...` file in the same directory, calls `sync_all()`,
/// and renames into place before returning the canonicalized [`ResolvedSharedFile`].
pub fn write_shared_media_bytes(
    shared_dir: &Path,
    subdir: &str,
    filename_hint: &str,
    data: &[u8],
    mime_override: Option<&str>,
) -> Result<ResolvedSharedFile, String> {
    let size_bytes = data.len() as u64;
    if size_bytes == 0 {
        return Err("shared media data must not be empty (0 bytes)".to_string());
    }
    if size_bytes > MAX_SHARED_MEDIA_BYTES {
        return Err(format!(
            "shared media data exceeds maximum allowed size ({size_bytes} > {MAX_SHARED_MEDIA_BYTES} bytes)"
        ));
    }

    let safe_subdir = sanitize_subdir(subdir);
    let safe_name = sanitize_filename(filename_hint)
        .unwrap_or_else(|| DEFAULT_FILENAME.to_string());

    fs::create_dir_all(shared_dir)
        .map_err(|e| format!("failed to ensure shared_dir: {e}"))?;
    let root = fs::canonicalize(shared_dir)
        .map_err(|e| format!("failed to canonicalize shared_dir: {e}"))?;

    let target_dir = root.join(&safe_subdir);
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("failed to create shared media subdir: {e}"))?;

    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let digest = Sha256::digest(data);
    let hash_hex = hex::encode(digest);
    let sha256_12 = &hash_hex[..12];

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = target_dir.join(format!(".tmp-{ts_ms}-{pid}-{seq}-{sha256_12}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to write temporary shared media file: {e}"));
    }

    let final_name = format!("{ts_ms}-{sha256_12}-{safe_name}");
    let final_path = target_dir.join(&final_name);
    if let Err(e) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to move temporary shared media file into place: {e}"
        ));
    }

    let full_path = fs::canonicalize(&final_path)
        .map_err(|e| format!("failed to canonicalize written shared media file: {e}"))?;
    if full_path == root || !full_path.starts_with(&root) {
        return Err("written shared media file escaped shared media directory".to_string());
    }

    let rel = full_path
        .strip_prefix(&root)
        .map_err(|e| format!("failed to compute relative shared media path: {e}"))?;
    let rel_path = rel.to_string_lossy().replace('\\', "/");

    let mime_type = resolve_mime_type(mime_override, &safe_name, &full_path);

    Ok(ResolvedSharedFile {
        full_path,
        rel_path,
        filename: safe_name,
        size_bytes,
        mime_type,
    })
}

#[cfg(windows)]
fn join_base_for_canonicalize(root: &Path) -> PathBuf {
    if let Some(s) = root.to_str() {
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if rest.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(rest);
            }
        }
    }
    root.to_path_buf()
}

#[cfg(not(windows))]
fn join_base_for_canonicalize(root: &Path) -> PathBuf {
    root.to_path_buf()
}

fn sanitize_subdir(subdir: &str) -> String {
    let cleaned: String = subdir
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if cleaned.is_empty() {
        DEFAULT_SUBDIR.to_string()
    } else {
        cleaned
    }
}

fn sanitize_filename(raw: &str) -> Option<String> {
    let segment = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())?;

    let mut cleaned = String::with_capacity(segment.len());
    for c in segment.chars() {
        if c == '\0' || c.is_control() {
            continue;
        }
        match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => cleaned.push('_'),
            _ => cleaned.push(c),
        }
    }

    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", ".");
    }

    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return None;
    }

    let limited = if trimmed.len() > MAX_FILENAME_BYTES {
        truncate_preserving_ext(trimmed, MAX_FILENAME_BYTES)
    } else {
        trimmed.to_string()
    };

    let final_trimmed = limited.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if final_trimmed.is_empty() {
        None
    } else {
        Some(final_trimmed.to_string())
    }
}

fn truncate_preserving_ext(name: &str, max_bytes: usize) -> String {
    if let Some(dot_idx) = name.rfind('.') {
        let ext = &name[dot_idx..];
        if dot_idx > 0 && ext.len() <= 20 && ext.len() < max_bytes {
            let max_stem = max_bytes - ext.len();
            let stem = truncate_utf8(&name[..dot_idx], max_stem)
                .trim_end_matches(|c: char| c.is_whitespace() || c == '.');
            let safe_stem = if stem.is_empty() { DEFAULT_FILENAME } else { stem };
            return format!("{safe_stem}{ext}");
        }
    }
    truncate_utf8(name, max_bytes)
        .trim_end_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string()
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn resolve_mime_type(mime_override: Option<&str>, filename: &str, full_path: &Path) -> String {
    if let Some(raw) = mime_override {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let ext = Path::new(filename)
        .extension()
        .or_else(|| full_path.extension())
        .and_then(|s| s.to_str());
    match ext {
        Some(e) => infer_mime_from_ext(e).to_string(),
        None => "application/octet-stream".to_string(),
    }
}

fn infer_mime_from_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => "application/pdf",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "doc" => "application/msword",
        "dwg" => "image/vnd.dwg",
        "dxf" => "image/vnd.dxf",
        "csv" => "text/csv",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}
