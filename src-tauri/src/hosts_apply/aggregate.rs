//! Selected-content aggregation.
//!
//! Mirrors `src/main/actions/list/getContentOfList.ts` from the
//! Electron build:
//!
//! 1. Recursively flatten the manifest tree.
//! 2. Keep nodes whose `on` flag is true.
//! 3. For each kept node, read its `entries/<id>.hosts` file (system
//!    nodes and folder/group nodes contribute empty content).
//! 4. Join with `"\n\n"`.
//! 5. If `remove_duplicate_records` is enabled, run the same
//!    domain/IP dedup pass `src/common/normalize.ts` does.
//!
//! Group/folder semantics: the renderer is responsible for propagating
//! `on` to a folder's children before calling apply (see
//! `setOnStateOfItem` in `src/common/hostsFn.ts`). We mirror Electron's
//! aggregation step exactly, so any changes to that propagation logic
//! land naturally without touching the Rust side.
//!
//! System nodes (`isSys === true`) have no `entries/<id>.hosts` file —
//! `entries::read_entry` returns empty for missing files, so they
//! gracefully contribute nothing. The system file itself is the
//! destination, not a source.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::storage::{entries, error::StorageError, paths::V5Paths};

/// Aggregate the content of every selected node in `list`, returning
/// the final string the renderer wants to write to `/etc/hosts`.
///
/// `list` is the manifest root in renderer-facing legacy shape (the
/// same shape `get_list` returns to the front end).
pub fn aggregate_selected_content(
    list: &[Value],
    paths: &V5Paths,
    remove_duplicate_records: bool,
) -> Result<String, StorageError> {
    let ids = selected_source_ids(list);
    let mut chunks: Vec<String> = Vec::with_capacity(ids.len());
    for id in &ids {
        let content = entries::read_entry(&paths.entries_dir, id)?;
        // 跳过空内容的 entries，避免 join("\n\n") 产生空行
        if !content.is_empty() {
            chunks.push(content);
        }
    }
    let mut content = chunks.join("\n\n");
    if remove_duplicate_records {
        content = remove_duplicate_records_pass(&content);
    }
    Ok(content)
}

/// 有序、去重的叶子来源 id。
///
/// 组合（group）按 `include` 顺序展开，成员即使自身开关关闭也参与聚合
/// （这是组合开关的意义）；重复引用与环引用只处理一次。本地自定义的
/// 排除规则（`as_hosts=false` / 脚本触发 / Markdown）在展开时同样生效。
fn selected_source_ids(list: &[Value]) -> Vec<String> {
    let mut flat: Vec<&Value> = Vec::new();
    flatten_refs(list, &mut flat);
    let by_id: HashMap<&str, &Value> = flat
        .iter()
        .filter_map(|node| node.get("id").and_then(Value::as_str).map(|id| (id, *node)))
        .collect();

    let mut visited: HashSet<&str> = HashSet::new();
    let mut ids: Vec<String> = Vec::new();
    for node in &flat {
        if is_on(node) {
            if let Some(id) = node.get("id").and_then(Value::as_str) {
                visit_source(id, &by_id, &mut visited, &mut ids);
            }
        }
    }
    ids
}

fn visit_source<'a>(
    id: &'a str,
    by_id: &HashMap<&'a str, &'a Value>,
    visited: &mut HashSet<&'a str>,
    ids: &mut Vec<String>,
) {
    if !visited.insert(id) {
        return;
    }
    let Some(node) = by_id.get(id) else {
        return;
    };
    // 系统 hosts 自身不作为来源。
    if id == "0" || node.get("is_sys").and_then(Value::as_bool) == Some(true) {
        return;
    }
    match node.get("type").and_then(Value::as_str).unwrap_or("local") {
        "group" => {
            if let Some(include) = node.get("include").and_then(Value::as_array) {
                for child in include.iter().filter_map(Value::as_str) {
                    visit_source(child, by_id, visited, ids);
                }
            }
        }
        "local" | "remote" => {
            if allowed_into_hosts(node) {
                ids.push(id.to_string());
            }
        }
        // 文件夹没有自身内容，其子项在扁平列表里单独处理。
        _ => {}
    }
}

fn flatten_refs<'a>(nodes: &'a [Value], out: &mut Vec<&'a Value>) {
    for node in nodes {
        out.push(node);
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            flatten_refs(children, out);
        }
    }
}

/// 标题以 `.md` 结尾（不区分大小写）= Markdown 文档条目。
/// 与前端 `isMarkdownTitle` 保持同一规则。
fn is_markdown_title(title: &str) -> bool {
    title.trim().to_lowercase().ends_with(".md")
}

/// 内容是否允许进入系统 hosts（与开关状态无关）。
fn allowed_into_hosts(node: &Value) -> bool {
    // 仅抓取/触发（as_hosts === false）的方案内容永远不进入系统 hosts，
    // 即使开关是开的，或被组合引用。
    if node.get("as_hosts").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    // Markdown 文档条目（标题 .md 结尾，或关联了本地 md 文件）永不进入
    // 系统 hosts：它的内容是文档而非 hosts 规则。即使 as_hosts 缺省/为
    // true（旧配置或手动编辑 manifest）也在此拦截。
    if let Some(title) = node.get("title").and_then(Value::as_str) {
        if is_markdown_title(title) {
            return false;
        }
    }
    if node
        .get("md_path")
        .and_then(Value::as_str)
        .map(|p| !p.trim().is_empty())
        .unwrap_or(false)
    {
        return false;
    }
    // 脚本触发方案（file:// 指向本机 .ps1）同样永不进入系统 hosts：
    // 它的运行输出不是 hosts 内容。即使 as_hosts 缺省/为 true（旧配置或
    // 手动编辑 manifest），也在此拦截，与 refresh 侧的触发型语义一致。
    if let Some(url) = node.get("url").and_then(Value::as_str) {
        if crate::script_trigger::is_script_trigger_url(url) {
            return false;
        }
    }
    true
}

fn is_on(node: &Value) -> bool {
    allowed_into_hosts(node) && node.get("on").and_then(Value::as_bool).unwrap_or(false)
}

// ---- duplicate-record removal ---------------------------------------------
//
// Direct port of `removeDuplicateRecords` in `src/common/normalize.ts`.
// Behavioural notes carried over verbatim so the renderer's preview
// (which still runs the JS version when reachable) and the Tauri-side
// apply produce identical output:
//
// - Lines that don't parse into ip + at least one domain are passed
//   through unchanged.
// - IPv4 and IPv6 addresses occupy independent namespaces — the same
//   domain pointing at both is not a duplicate.
// - For each duplicate domain set, an `# invalid hosts (repeated): ...`
//   marker line is appended right after the surviving line.
// - Output line endings follow the *current* platform, mirroring
//   `os.EOL` in the Node version. The privileged-write step in P2.E.2
//   re-normalises this to the system hosts file's preferred ending.

struct ParsedLine {
    ip: String,
    domains: Vec<String>,
    comment: String,
}

fn parse_line(line: &str) -> ParsedLine {
    let (cnt, comment) = match line.split_once('#') {
        Some((before, after)) => (before, after.trim().to_string()),
        None => (line, String::new()),
    };
    let normalized: String = cnt.trim().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = normalized.split(' ').filter(|s| !s.is_empty());
    let ip = parts.next().unwrap_or("").to_string();
    let domains: Vec<String> = parts.map(|s| s.to_string()).collect();
    ParsedLine {
        ip,
        domains,
        comment,
    }
}

fn format_line(ip: &str, domains: &[String], comment: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(ip.to_string());
    parts.push(domains.join(" "));
    if !comment.is_empty() {
        parts.push(format!("# {comment}"));
    }
    parts.join(" ").trim().to_string()
}

fn format_comment_only(comment: &str) -> String {
    // Mirrors `formatLine({ comment })` — empty ip and empty domains.
    if comment.is_empty() {
        String::new()
    } else {
        format!("# {comment}")
    }
}

fn remove_duplicate_records_pass(content: &str) -> String {
    use std::collections::HashSet;

    let mut seen: HashSet<String> = HashSet::new();
    let mut new_lines: Vec<String> = Vec::new();

    for line in content.split('\n') {
        let parsed = parse_line(line);
        if parsed.ip.is_empty() || parsed.domains.is_empty() {
            new_lines.push(line.to_string());
            continue;
        }
        let ipv = if parsed.ip.contains(':') { 6 } else { 4 };

        let mut new_domains: Vec<String> = Vec::new();
        let mut duplicate_domains: Vec<String> = Vec::new();
        for domain in &parsed.domains {
            let key = format!("{domain}_{ipv}");
            if seen.contains(&key) {
                duplicate_domains.push(domain.clone());
            } else {
                seen.insert(key);
                new_domains.push(domain.clone());
            }
        }

        if !new_domains.is_empty() {
            new_lines.push(format_line(&parsed.ip, &new_domains, &parsed.comment));
        }
        if !duplicate_domains.is_empty() {
            let inner = format_line(&parsed.ip, &duplicate_domains, "");
            let comment = format!("invalid hosts (repeated): {inner}");
            new_lines.push(format_comment_only(&comment));
        }
    }

    new_lines.join(line_ending())
}

#[cfg(target_os = "windows")]
fn line_ending() -> &'static str {
    "\r\n"
}

#[cfg(not(target_os = "windows"))]
fn line_ending() -> &'static str {
    "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::paths::V5Paths;
    use serde_json::json;

    fn temp_paths(name: &str) -> V5Paths {
        let root = std::env::temp_dir().join(format!(
            "swh-aggregate-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = V5Paths::under(root);
        std::fs::create_dir_all(&paths.entries_dir).unwrap();
        paths
    }

    #[test]
    fn fetch_only_nodes_are_excluded_from_aggregation() {
        let paths = temp_paths("fetch-only");
        entries::write_entry(&paths.entries_dir, "hosts-node", "127.0.0.1 a.com\n").unwrap();
        entries::write_entry(&paths.entries_dir, "fetch-node", "{\"code\":200}\n").unwrap();

        // hosts-node: as_hosts → included. fetch-node: as_hosts=false,
        // on=true → must still be excluded. no-as-host: as_hosts 缺省 →
        // 视为 hosts（entries 缺失 → 空内容，不报错）。
        let list = json!([
            { "id": "hosts-node", "type": "remote", "on": true, "as_hosts": true },
            { "id": "fetch-node", "type": "remote", "on": true, "as_hosts": false },
            { "id": "no-as-host", "type": "remote", "on": true },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();

        assert!(content.contains("127.0.0.1 a.com"));
        assert!(!content.contains("code"));
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn markdown_titled_nodes_are_excluded_from_aggregation() {
        let paths = temp_paths("markdown");
        entries::write_entry(&paths.entries_dir, "md-node", "# Readme\n\nHello\n").unwrap();
        entries::write_entry(&paths.entries_dir, "hosts-node", "127.0.0.1 a.com\n").unwrap();

        // md-node: 标题 .md 结尾且 on=true、as_hosts 缺省（防御性拦截）。
        let list = json!([
            { "id": "md-node", "title": "readme.md", "type": "local", "on": true },
            { "id": "hosts-node", "title": "Work", "type": "local", "on": true },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();

        assert!(content.contains("127.0.0.1 a.com"));
        assert!(!content.contains("# Readme"));
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn md_path_nodes_are_excluded_from_aggregation() {
        let paths = temp_paths("md-path");
        entries::write_entry(&paths.entries_dir, "md-file-node", "# Notes\n").unwrap();

        // md_path 条目即使标题不是 .md、as_hosts 缺省，也绝不进入系统 hosts。
        let list = json!([
            {
                "id": "md-file-node", "title": "Notes", "type": "local", "on": true,
                "md_path": "C:\\docs\\notes.md",
            },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();
        assert!(!content.contains("# Notes"));
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn groups_apply_included_members_in_reference_order() {
        let paths = temp_paths("group-order");
        entries::write_entry(&paths.entries_dir, "a", "127.0.0.1 a.test\n").unwrap();
        entries::write_entry(&paths.entries_dir, "b", "127.0.0.1 b.test\n").unwrap();

        // 成员自身开关关闭，组合开关打开 → 两个成员都生效、按 include 顺序。
        let list = json!([
            {
                "id": "g", "type": "group", "on": true,
                "include": ["b", "a"],
            },
            { "id": "a", "type": "local", "on": false },
            { "id": "b", "type": "local", "on": false },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();
        // entries 文件自带结尾换行，join 后行间是 \n\n\n；只校验顺序与内容。
        assert!(content.contains("127.0.0.1 b.test"));
        assert!(content.contains("127.0.0.1 a.test"));
        assert!(content.find("b.test") < content.find("a.test"));
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn groups_break_cycles_and_dedupe_shared_members() {
        let paths = temp_paths("group-cycle");
        entries::write_entry(&paths.entries_dir, "a", "127.0.0.1 a.test\n").unwrap();

        // g1 引用 g2，g2 又引用 g1；a 同时被 g1 直接引用并自身开启。
        let list = json!([
            { "id": "g1", "type": "group", "on": true, "include": ["g2", "a"] },
            { "id": "g2", "type": "group", "on": false, "include": ["g1", "a"] },
            { "id": "a", "type": "local", "on": true },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();
        // 环引用不会死循环；共享成员只出现一次。
        assert_eq!(content.matches("127.0.0.1 a.test").count(), 1);
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn groups_skip_members_excluded_from_hosts() {
        let paths = temp_paths("group-excluded");
        entries::write_entry(&paths.entries_dir, "fetch", "{\"code\":200}\n").unwrap();
        entries::write_entry(&paths.entries_dir, "script", "run output\n").unwrap();
        entries::write_entry(&paths.entries_dir, "doc", "# Readme\n").unwrap();
        entries::write_entry(&paths.entries_dir, "ok", "127.0.0.1 ok.test\n").unwrap();

        let list = json!([
            {
                "id": "g", "type": "group", "on": true,
                "include": ["fetch", "script", "doc", "ok", "missing"],
            },
            { "id": "fetch", "type": "remote", "on": true, "as_hosts": false,
              "url": "https://example.test/x" },
            { "id": "script", "type": "remote", "on": true,
              "url": "file:///C:/x/run.ps1" },
            { "id": "doc", "type": "local", "on": true, "title": "readme.md" },
            { "id": "ok", "type": "local", "on": false },
        ])
        .as_array()
        .cloned()
        .unwrap();

        let content = aggregate_selected_content(&list, &paths, false).unwrap();
        assert!(content.contains("127.0.0.1 ok.test"));
        assert!(!content.contains("code"));
        assert!(!content.contains("run output"));
        assert!(!content.contains("# Readme"));
        std::fs::remove_dir_all(&paths.root).ok();
    }

    #[test]
    fn is_markdown_title_is_case_insensitive_and_trimmed() {
        assert!(is_markdown_title("readme.md"));
        assert!(is_markdown_title("README.MD"));
        assert!(is_markdown_title("  notes.Md  "));
        assert!(!is_markdown_title("hosts"));
        assert!(!is_markdown_title("readme.md.hosts"));
    }
}
