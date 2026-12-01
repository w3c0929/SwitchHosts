//! System hosts write orchestration.
//!
//! Mirrors the Electron `setSystemHosts` flow in
//! [src/main/actions/hosts/setSystemHosts.ts]:
//!
//! 1. Normalize line endings to LF in memory.
//! 2. If `write_mode == "append"`, splice the new content under the
//!    `# --- SWITCHHOSTS_CONTENT_START ---` marker, dropping anything
//!    that was previously below it.
//! 3. Convert to platform-native line endings for the on-disk content.
//! 4. Read the current system hosts file. If the new payload is
//!    byte-identical (compared via stable hash), short-circuit with
//!    success — avoids triggering an OS auth prompt for a no-op.
//! 5. Try a direct write. On `PermissionDenied`, fall through to the
//!    elevation helper. The renderer's password dialog flow is
//!    deliberately *not* invoked: we let the OS prompt the user.
//! 6. On success, return both the previous and the new content so the
//!    calling command can append two history entries (matches Electron).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use super::elevation::write_privileged;
use super::error::HostsApplyError;

const CONTENT_START_MARKER: &str = "# --- SWITCHHOSTS_CONTENT_START ---";
const CONTENT_END_MARKER: &str = "# --- SWITCHHOSTS_CONTENT_END ---";

#[cfg(not(target_os = "windows"))]
const UNIX_SYSTEM_HOSTS_PATH: &str = "/etc/hosts";

pub struct ApplyOutcome {
    pub previous_content: String,
    pub new_content: String,
    /// True when the file was already up-to-date and no write happened.
    /// Renderer-visible result is still success in that case, but the
    /// caller can skip recording redundant history entries.
    pub unchanged: bool,
}

/// Write `aggregated_content` to the system hosts file using the
/// configured `write_mode`. Returns the previous + new content on
/// success so the caller can persist apply history.
pub fn apply_to_system_hosts(
    aggregated_content: &str,
    write_mode: &str,
) -> Result<ApplyOutcome, HostsApplyError> {
    let target = system_hosts_path()?;
    let content_lf = normalize_line_endings(aggregated_content);

    let previous_raw = read_system_hosts(&target).unwrap_or_default();
    let previous_lf = normalize_line_endings(&previous_raw);

    let final_content_lf = if write_mode == "append" {
        make_append_content(&previous_lf, &content_lf)
    } else {
        content_lf.clone()
    };

    let disk_content = restore_line_endings(&final_content_lf);

    if hash_str(&previous_raw) == hash_str(&disk_content) {
        return Ok(ApplyOutcome {
            previous_content: previous_lf,
            new_content: final_content_lf,
            unchanged: true,
        });
    }

    match std::fs::write(&target, disk_content.as_bytes()) {
        Ok(()) => Ok(ApplyOutcome {
            previous_content: previous_lf,
            new_content: final_content_lf,
            unchanged: false,
        }),
        Err(e) if is_permission_denied(&e) => {
            // Prefer the silent macOS helper; falls back to OS-native
            // elevation (AEWP / pkexec / UAC) for any other platform or
            // when the helper isn't available.
            write_privileged(&target, &disk_content)?;
            Ok(ApplyOutcome {
                previous_content: previous_lf,
                new_content: final_content_lf,
                unchanged: false,
            })
        }
        Err(e) => Err(HostsApplyError::Io {
            message: format!("write {}: {e}", target.display()),
        }),
    }
}

fn read_system_hosts(target: &Path) -> Result<String, HostsApplyError> {
    match std::fs::read_to_string(target) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(HostsApplyError::Io {
            message: format!("read {}: {e}", target.display()),
        }),
    }
}

fn is_permission_denied(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied
}

pub fn system_hosts_path() -> Result<PathBuf, HostsApplyError> {
    #[cfg(target_os = "windows")]
    {
        windows_system_hosts_path()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(PathBuf::from(UNIX_SYSTEM_HOSTS_PATH))
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_system_hosts_path() -> Result<PathBuf, HostsApplyError> {
    Ok(windows_hosts_path_from_windows_dir(&system_windows_dir()?))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_hosts_path_from_windows_dir(windows_dir: &Path) -> PathBuf {
    normalized_windows_dir_for_join(windows_dir)
        .join("System32")
        .join("drivers")
        .join("etc")
        .join("hosts")
}

#[cfg(any(target_os = "windows", test))]
fn normalized_windows_dir_for_join(windows_dir: &Path) -> PathBuf {
    let rendered = windows_dir.as_os_str().to_string_lossy();
    let bytes = rendered.as_bytes();

    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        PathBuf::from(format!("{rendered}\\"))
    } else {
        windows_dir.to_path_buf()
    }
}

#[cfg(target_os = "windows")]
fn system_windows_dir() -> Result<PathBuf, HostsApplyError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    let mut buf = vec![0u16; 260];
    loop {
        let len = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 {
            return Err(HostsApplyError::Io {
                message: "GetSystemWindowsDirectoryW failed".to_string(),
            });
        }

        let len = len as usize;
        if len < buf.len() {
            buf.truncate(len);
            return Ok(PathBuf::from(OsString::from_wide(&buf)));
        }

        buf.resize(len + 1, 0);
    }
}

// ---- line ending normalisation ---------------------------------------------

fn normalize_line_endings(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(target_os = "windows")]
fn restore_line_endings(s: &str) -> String {
    s.replace('\n', "\r\n")
}

#[cfg(not(target_os = "windows"))]
fn restore_line_endings(s: &str) -> String {
    s.to_string()
}

// ---- append-mode helper ----------------------------------------------------

/// Rebuild the hosts file around the SwitchHosts-managed section.
///
/// Layout: `head`（START 之前，原样保留）+ START/END 包裹的托管区 +
/// `tail`（END 之后，原样保留）。保留 tail 是关键：其它工具（Docker
/// Desktop、VPN 客户端）追加到文件末尾的记录不会再被下一次应用丢弃。
///
/// 托管内容为空但存在 tail 时保留一个空的 START/END 锚点：否则下一次
/// 非空应用会在 tail 之后重建托管区，把顺序颠倒（hosts 先匹配先生效）。
///
/// 接缝统一整理（head 去尾空白、tail 去首尾空白、标记两侧固定空行），
/// 保证相同内容重复应用得到完全相同的字节，写入前的比较才可靠。
fn make_append_content(previous_lf: &str, new_content_lf: &str) -> String {
    let (head, tail) = split_around_managed_section(previous_lf);
    let head = head.trim_end();
    let tail = tail.trim();
    let content = strip_marker_lines(new_content_lf);
    let content = content.trim();

    let mut parts: Vec<String> = Vec::new();
    if !head.is_empty() {
        parts.push(head.to_string());
    }
    if !content.is_empty() {
        parts.push(format!(
            "{CONTENT_START_MARKER}\n\n{content}\n\n{CONTENT_END_MARKER}"
        ));
    } else if !tail.is_empty() {
        parts.push(format!("{CONTENT_START_MARKER}\n\n{CONTENT_END_MARKER}"));
    }
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }

    let mut result = parts.join("\n\n");
    result.push('\n');
    result
}

/// 标记只有独占一行时才算边界；行内注释里引用的标记属于内容。
fn is_marker_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == CONTENT_START_MARKER || trimmed == CONTENT_END_MARKER
}

/// 把旧 hosts 内容拆成 (head, tail)。
///
/// END 只在 START 之后查找；START 之前出现的孤立 END 留在 head 里不动。
/// 没有 END（旧版本写出的文件）时 tail 为空：START 到文件末尾都归
/// SwitchHosts 所有，与旧行为一致。
fn split_around_managed_section(previous_lf: &str) -> (&str, &str) {
    let Some((start_begin, start_end)) = find_marker_line(previous_lf, 0, CONTENT_START_MARKER)
    else {
        return (previous_lf, "");
    };

    let head = &previous_lf[..start_begin];

    match find_marker_line(previous_lf, start_end, CONTENT_END_MARKER) {
        Some((_, end_end)) => (head, &previous_lf[end_end..]),
        None => (head, ""),
    }
}

/// 找到 `from` 之后第一行（trim 后）等于 `marker` 的行，返回行首与行尾
/// 字节偏移（行尾不含换行符）。
fn find_marker_line(text: &str, from: usize, marker: &str) -> Option<(usize, usize)> {
    let mut line_start = from;
    for segment in text[from..].split_inclusive('\n') {
        let line = segment.strip_suffix('\n').unwrap_or(segment);
        if line.trim() == marker {
            return Some((line_start, line_start + line.len()));
        }
        line_start += segment.len();
    }
    None
}

/// 聚合内容里若整行就是标记行，直接丢掉：否则下一次解析会提前结束
/// 托管区，把剩余内容永久漏进 tail。只是包含标记子串的行不受影响。
fn strip_marker_lines(content_lf: &str) -> String {
    if !content_lf.lines().any(is_marker_line) {
        return content_lf.to_string();
    }

    content_lf
        .lines()
        .filter(|line| !is_marker_line(line))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- comparison hash --------------------------------------------------------

/// Stable in-process content hash. We don't need cryptographic
/// strength — only "are these two byte sequences the same" — so a
/// `DefaultHasher` is plenty and avoids pulling md5/sha into Cargo.toml.
fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        make_append_content, windows_hosts_path_from_windows_dir, CONTENT_END_MARKER,
        CONTENT_START_MARKER,
    };

    #[test]
    fn append_preserves_records_after_the_end_marker() {
        let previous = format!(
            "# local\n\n{CONTENT_START_MARKER}\n\nold\n\n{CONTENT_END_MARKER}\n\n# docker\n127.0.0.1 docker.test\n"
        );
        let next = make_append_content(&previous, "new\n");
        assert!(next.starts_with("# local\n\n"));
        assert!(next.contains(&format!("{CONTENT_START_MARKER}\n\nnew\n\n{CONTENT_END_MARKER}")));
        // 其它工具追加的记录必须保留。
        assert!(next.contains("# docker\n127.0.0.1 docker.test"));
        assert!(next.ends_with("127.0.0.1 docker.test\n"));
    }

    #[test]
    fn append_replaces_legacy_section_without_end_marker() {
        let previous =
            format!("# local\n\n{CONTENT_START_MARKER}\n\nold\n127.0.0.1 stale.test\n");
        let next = make_append_content(&previous, "new\n");
        assert!(next.contains(&format!("{CONTENT_START_MARKER}\n\nnew\n\n{CONTENT_END_MARKER}")));
        assert!(!next.contains("stale.test"));
        // 旧文件在本次应用后补上 END 标记。
        assert_eq!(next.matches(CONTENT_END_MARKER).count(), 1);
    }

    #[test]
    fn append_is_idempotent() {
        let previous = format!(
            "head\n\n{CONTENT_START_MARKER}\n\nold\n\n{CONTENT_END_MARKER}\n\ntail\n"
        );
        let once = make_append_content(&previous, "same\n");
        let twice = make_append_content(&once, "same\n");
        assert_eq!(once, twice);
    }

    #[test]
    fn append_keeps_anchor_when_content_is_empty_but_tail_exists() {
        let previous = format!(
            "head\n\n{CONTENT_START_MARKER}\n\nold\n\n{CONTENT_END_MARKER}\n\ntail\n"
        );
        let next = make_append_content(&previous, "");
        assert!(next.contains(&format!("{CONTENT_START_MARKER}\n\n{CONTENT_END_MARKER}")));
        assert!(next.contains("tail"));
        // 锚点必须在 tail 之前（hosts 先匹配先生效）。
        let start = next.find(CONTENT_START_MARKER).unwrap();
        let tail = next.find("tail").unwrap();
        assert!(start < tail);
    }

    #[test]
    fn append_strips_marker_lines_from_content() {
        let content = format!("127.0.0.1 a.test\n{CONTENT_END_MARKER}\n127.0.0.1 b.test\n");
        let next = make_append_content("", &content);
        assert_eq!(next.matches(CONTENT_END_MARKER).count(), 1);
        assert!(next.contains("127.0.0.1 a.test"));
        assert!(next.contains("127.0.0.1 b.test"));
    }

    #[test]
    fn windows_hosts_path_uses_resolved_windows_directory() {
        let windows_dir = Path::new(r"D:\Windows");
        let path = windows_hosts_path_from_windows_dir(windows_dir);

        assert!(path.starts_with(windows_dir));
        assert!(path.ends_with(
            Path::new("System32")
                .join("drivers")
                .join("etc")
                .join("hosts")
        ));
    }

    #[test]
    fn windows_hosts_path_normalizes_drive_root_windows_directory() {
        let path = windows_hosts_path_from_windows_dir(Path::new(r"D:"));
        let rendered = path.to_string_lossy();

        assert!(rendered.starts_with(r"D:\"));
        assert!(!rendered.starts_with(r"D:System32"));
        assert!(path.ends_with(
            Path::new("System32")
                .join("drivers")
                .join("etc")
                .join("hosts")
        ));
    }
}
