//! Remote `hosts` refresh, both renderer-driven and time-driven.
//!
//! Mirrors the Electron implementation in
//! [src/main/actions/hosts/refresh.ts] and [src/main/libs/cron.ts]:
//!
//! - `refresh_one` fetches the URL of a remote node, writes the new
//!   content to `entries/<id>.hosts` if it differs from the current
//!   contents, and updates `last_refresh` / `last_refresh_ms` on the
//!   node in the manifest.
//! - The background scanner wakes when the *earliest* remote node
//!   becomes due (instead of a fixed 60s poll), so per-node intervals
//!   — including custom short ones like 10s — are honored as close to
//!   their configured value as the minimum wake floor allows. It falls
//!   back to a 60s poll only when no node has a due time yet.
//!
//! Locking discipline (per implementation-notes A5): the HTTP fetch
//! happens *outside* `store_lock`, since it can block for many
//! seconds. We acquire the lock only for the read-modify-write of
//! manifest.json, and *re-find* the target node by id at lock time so
//! a concurrent renderer edit doesn't get clobbered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::process::Command as TokioCommand;
use tokio::time::timeout;

use crate::http;
use crate::script_trigger;
use crate::storage::{entries, manifest::Manifest, AppState, RefreshFailureRecord};

/// Fallback poll interval: slept when no remote node has a due time
/// yet, and the upper bound for any single wake delay.
const SCAN_INTERVAL: Duration = Duration::from_secs(60);
/// Minimum wake delay. Prevents a busy loop when a refresh keeps
/// failing (the node's `last_refresh_ms` is never advanced, so it stays
/// "due" — without this floor the scanner would spin on it every tick).
const SCAN_MIN_WAKE: Duration = Duration::from_secs(5);

/// Result of a single refresh attempt. Translated into the renderer's
/// `IOperationResult` shape (`{success, code?, message?, data?}`) at
/// the command boundary.
#[derive(Debug)]
pub enum RefreshOutcome {
    /// Fetched and written.
    Updated { node: Value },
    /// Fetched, content unchanged on disk; node still touched
    /// (`last_refresh*` updated) so the next scan tick respects the
    /// interval.
    Unchanged { node: Value },
}

#[derive(Debug, Clone)]
pub enum RefreshError {
    /// Node id doesn't exist in the manifest.
    InvalidId,
    /// Node exists but isn't a remote node.
    NotRemote,
    /// Node has no URL set.
    NoUrl,
    /// HTTP / network failure, file:// read failure, etc.
    Fetch { message: String },
    /// Filesystem failure during the write or manifest update.
    Storage { message: String },
}

impl RefreshError {
    pub fn into_renderer_value(self) -> Value {
        let (code, message) = match self {
            RefreshError::InvalidId => ("invalid_id", "node not found".to_string()),
            RefreshError::NotRemote => ("not_remote", "node is not a remote hosts".to_string()),
            RefreshError::NoUrl => ("no_url", "remote node has no URL".to_string()),
            RefreshError::Fetch { message } => ("fetch_failed", message),
            RefreshError::Storage { message } => ("storage_failed", message),
        };
        json!({
            "success": false,
            "code": code,
            "message": message,
        })
    }
}

/// Refresh a single remote node by id.
pub async fn refresh_one<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    id: &str,
) -> Result<RefreshOutcome, RefreshError> {
    refresh_one_inner(app, state, id, true).await
}

/// RAII guard marking a node's refresh as in-flight. Acquire before the
/// blocking fetch / script run and drop on every exit path (including
/// errors), so a concurrent caller for the same id — a manual refresh
/// racing the background scanner, or two scanner wakes overlapping —
/// skips instead of double-fetching (double script run, double
/// download, double notification). `acquire` returns `None` when the
/// node is already being refreshed.
struct InflightGuard<'a> {
    state: &'a AppState,
    id: String,
}

impl<'a> InflightGuard<'a> {
    fn acquire(state: &'a AppState, id: &str) -> Option<Self> {
        let mut set = state
            .inflight_refreshes
            .lock()
            .expect("inflight refreshes mutex poisoned");
        if !set.insert(id.to_string()) {
            return None;
        }
        Some(Self {
            state,
            id: id.to_string(),
        })
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.state
            .inflight_refreshes
            .lock()
            .expect("inflight refreshes mutex poisoned")
            .remove(&self.id);
    }
}

/// Refresh wrapper: runs the real refresh then books the outcome into
/// the failure-throttle table. A success (or an in-flight skip — the
/// other caller will book it) clears the record; a failure opens a
/// retry slot. The scan-side filters in [`collect_due_remote_ids`] /
/// [`next_due_wait_ms`] read this table so a failed node is retried at
/// most once per cycle and then skipped until its interval elapses.
async fn refresh_one_inner<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    id: &str,
    emit_content_changed: bool,
) -> Result<RefreshOutcome, RefreshError> {
    let outcome = refresh_one_impl(app, state, id, emit_content_changed).await;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut failures = state
        .refresh_failures
        .lock()
        .expect("refresh failures mutex poisoned");
    match &outcome {
        Ok(_) => {
            // 成功（含 in-flight 跳过——真正在刷的那个调用方会落账）：
            // 清除节流记录，后续自动刷新按正常周期。
            failures.remove(id);
        }
        Err(_) => match failures.entry(id.to_string()) {
            // 无记录（周期首败）→ 记 first_failed_ms，开放一次重试。
            // 已有记录（重试也失败）→ 标记 retried，节流到周期结束。
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(RefreshFailureRecord {
                    first_failed_ms: now_ms,
                    retried: false,
                });
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                e.get_mut().retried = true;
            }
        },
    }
    outcome
}

async fn refresh_one_impl<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    id: &str,
    emit_content_changed: bool,
) -> Result<RefreshOutcome, RefreshError> {
    // Step 1: snapshot the node from the current manifest. No lock —
    // we only need to read.
    let manifest = Manifest::load(&state.paths).map_err(|e| RefreshError::Storage {
        message: e.to_string(),
    })?;
    let snapshot = match find_node(&manifest.root, id) {
        Some(n) => n,
        None => return Err(RefreshError::InvalidId),
    };
    if snapshot.get("type").and_then(Value::as_str) != Some("remote") {
        return Err(RefreshError::NotRemote);
    }
    let url = match snapshot.get("url").and_then(Value::as_str) {
        Some(u) if !u.is_empty() => u.to_string(),
        _ => return Err(RefreshError::NoUrl),
    };
    // Register as in-flight BEFORE any blocking work. A concurrent
    // caller for the same id (manual refresh vs background scanner)
    // gets `None` here and returns Unchanged — no duplicate fetch,
    // script run, download or notification. See InflightGuard.
    let Some(_inflight) = InflightGuard::acquire(state, id) else {
        return Ok(RefreshOutcome::Unchanged { node: snapshot });
    };
    // 内容用途：缺省/true 视为 hosts 内容；false = 仅抓取/触发，
    // 内容不进入 hosts 管线（不写 entries、不产生内容变更事件），
    // 按字节读取并原样镜像到 save_path。
    let as_hosts = snapshot.get("as_hosts").and_then(Value::as_bool) != Some(false);

    // Step 2 + 2.5 + 3: 按用途分两条路径。
    //  - 脚本触发方案（file:// 指向本机 .ps1）：执行该脚本（触发型
    //    运行），运行结果（stdout/stderr + 退出码）写回内部 entries 供
    //    右侧编辑器查看；不产生内容变更事件、绝不进入系统 hosts 管线
    //    （aggregate 侧有同名防御），有 save_path 时镜像输出到该文件。
    //  - hosts 方案：fetch_remote 按文本读取（hosts 上限 32MB、30s 超时），
    //    LF 规范化后镜像到 save_path，再写入内部 entries。
    //  - 仅抓取/下载方案（有 save_path）：流式下载（不设大小上限、默认
    //    30s 超时、禁用解压），响应字节原样写入 save_path，完成或失败时
    //    推送通知（Webhook + 系统通知 + 应用内提示）。
    //  - 仅抓取/触发方案（无 save_path）：发起请求、读取响应文本写回内部
    //    entries 供右侧查看（不产生内容变更事件、不进 hosts 管线）。
    let mut content_changed = false;
    // 刷新成功后是否推送通知（成功后用 Step 4 的最新配置推送，
    // 防竞态——用户可能正在切换渠道或增删 webhook）。
    let mut refresh_success_notify = false;
    // 脚本方案：执行成功但退出码非 0 时，刷新本身算完成（结果已写入
    // entries），但按失败推送通知并附退出码说明。
    let mut script_failure_detail: Option<String> = None;
    if let Some(script_path) = script_trigger::script_path_from_url(&url) {
        // 产物输出目录：配置了「本地保存路径」（且未被 save_path_enabled
        // 关闭）时以该目录作为脚本的工作目录，脚本生成的相对路径文件落在
        // 那里；否则默认落在脚本自身所在目录。save_path 对脚本方案不再
        // 作为「运行日志镜像文件」使用。
        let output_dir = {
            let enabled = snapshot.get("save_path_enabled").and_then(Value::as_bool) != Some(false);
            if enabled {
                snapshot
                    .get("save_path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            } else {
                None
            }
        };
        match run_script_trigger(&script_path, output_dir.as_deref()).await {
            Ok(run) => {
                let new_content = entries::normalize_to_lf(&format_script_run_output(&url, &run));
                // 与内部 entries 比对后写回（避免每次刷新都触发磁盘写入）。
                let old_content = entries::read_entry(&state.paths.entries_dir, id)
                    .map_err(|e| RefreshError::Storage {
                        message: e.to_string(),
                    })?;
                if old_content != new_content {
                    entries::write_entry(&state.paths.entries_dir, id, &new_content)
                        .map_err(|e| RefreshError::Storage {
                            message: e.to_string(),
                        })?;
                }
                if run.success {
                    refresh_success_notify = true;
                } else {
                    script_failure_detail = Some(format!(
                        "Script exited with code {}",
                        run.exit_code
                    ));
                }
            }
            Err(message) => {
                // 脚本无法运行（文件缺失 / 无法启动 PowerShell 等）：
                // 与其它刷新失败一致——显式重读 manifest，用当时的配置
                // 推送失败通知，再返回错误。
                if let Ok(fresh_manifest) = Manifest::load(&state.paths) {
                    if let Some(node) = find_node(&fresh_manifest.root, id) {
                        crate::webhook::notify_download_outcome(app, state, &node, false, &message);
                    }
                }
                return Err(RefreshError::Fetch { message });
            }
        }
    } else if as_hosts {
        let new_content = fetch_remote(&url, state, &snapshot).await.map_err(|e| {
            // hosts 型方案刷新失败时也推送通知
            let message = match &e {
                RefreshError::Fetch { message } => message.clone(),
                _ => format!("{e:?}"),
            };
            if let Ok(fresh_manifest) = Manifest::load(&state.paths) {
                if let Some(node) = find_node(&fresh_manifest.root, id) {
                    crate::webhook::notify_download_outcome(
                        app,
                        state,
                        &node,
                        false,
                        &message,
                    );
                }
            }
            e
        })?;

        if let Some(save_path) = snapshot.get("save_path").and_then(Value::as_str) {
            let save_path = save_path.trim();
            if !save_path.is_empty() {
                if let Err(message) = write_save_copy(save_path, &new_content) {
                    log::warn!("remote {id}: failed to mirror content to save_path: {message}");
                }
            }
        }

        // 与内部 entries 比对（always LF on disk）。remote payload may use
        // CRLF, so normalize before comparing — otherwise a CRLF response
        // would defeat the equality check on every poll and we'd emit a
        // spurious "content changed" event each tick.
        let old_content =
            entries::read_entry(&state.paths.entries_dir, id).map_err(|e| RefreshError::Storage {
                message: e.to_string(),
            })?;
        let new_content_lf = entries::normalize_to_lf(&new_content);
        content_changed = old_content != new_content_lf;
        if content_changed {
            entries::write_entry(&state.paths.entries_dir, id, &new_content_lf).map_err(|e| {
                RefreshError::Storage {
                    message: e.to_string(),
                }
            })?;
        }
        refresh_success_notify = true;
    } else {
        // 仅抓取/下载方案：不设大小上限、不设特殊超时（沿用默认 30s）。
        //  - 配置了 save_path（下载型）：流式下载，边下边写 `<目标>.part`，
        //    成功后原子替换目标文件（二进制字节原样保留，不整包驻留内存）；
        //    完成/失败时推送通知（Webhook + 系统通知 + 应用内提示）。失败
        //    返回错误（下载就是该方案的目的，应让用户看见）。
        //  - 未配置（触发型）：发起请求并读取响应文本写回内部 entries，供
        //    右侧查看（如 send-mail API 返回的 JSON）；不产生内容变更事件、
        //    不进 hosts 管线。
        match snapshot.get("save_path").and_then(Value::as_str) {
            Some(p) if !p.trim().is_empty() => {
                let save_path = p.trim();
                let result = download_to_file(&url, save_path, state, &snapshot).await;
                match result {
                    Ok(()) => {
                        // 下载成功后，尝试读取文件内容写回 entries 缓存，
                        // 供右侧编辑器查看（文本/JSON 等可正常显示；
                        // 二进制文件写入提示信息，避免乱码）。
                        if let Ok(bytes) = std::fs::read(save_path) {
                            let preview = if let Ok(text) = String::from_utf8(bytes) {
                                text
                            } else {
                                format!(
                                    "[Binary file saved to {} — {} bytes]",
                                    save_path,
                                    std::fs::metadata(save_path)
                                        .map(|m| m.len())
                                        .unwrap_or(0)
                                )
                            };
                            let _ = entries::write_entry(
                                &state.paths.entries_dir,
                                id,
                                &entries::normalize_to_lf(&preview),
                            );
                        }
                        // 成功：不在抓取时快照上发通知，等 Step 4 用
                        // 锁内重读的"最新"配置（updated_snapshot）再推送，
                        // 避免抓取期间用户切换渠道/改 webhook 造成竞态。
                        refresh_success_notify = true;
                    }
                    Err(e) => {
                        let message = match &e {
                            RefreshError::Fetch { message } => message.clone(),
                            _ => format!("{e:?}"),
                        };
                        // 失败：显式重新读取 manifest，用当时的配置推送
                        //（含失败描述），再返回错误。
                        if let Ok(fresh_manifest) = Manifest::load(&state.paths) {
                            if let Some(node) = find_node(&fresh_manifest.root, id) {
                                crate::webhook::notify_download_outcome(
                                    app,
                                    state,
                                    &node,
                                    false,
                                    &message,
                                );
                            }
                        }
                        return Err(e);
                    }
                }
            }
            _ => {
                // 触发型：读取响应文本并写回内部缓存（右侧编辑器在
                // hosts_refreshed 时自动重新加载显示）。
                let new_content = fetch_remote(&url, state, &snapshot).await.map_err(|e| {
                    let message = match &e {
                        RefreshError::Fetch { message } => message.clone(),
                        _ => format!("{e:?}"),
                    };
                    if let Ok(fresh_manifest) = Manifest::load(&state.paths) {
                        if let Some(node) = find_node(&fresh_manifest.root, id) {
                            crate::webhook::notify_download_outcome(
                                app,
                                state,
                                &node,
                                false,
                                &message,
                            );
                        }
                    }
                    e
                })?;
                entries::write_entry(&state.paths.entries_dir, id, &new_content)
                    .map_err(|e| RefreshError::Storage {
                        message: e.to_string(),
                    })?;
                // 触发型方案也推送成功通知
                refresh_success_notify = true;
            }
        }
    }

    // Step 4: re-acquire the manifest under the store lock and stamp
    // last_refresh / last_refresh_ms on the (possibly relocated) node.
    let updated_snapshot = {
        let _guard = state.store_lock.lock().expect("store lock poisoned");
        let mut manifest = Manifest::load(&state.paths).map_err(|e| RefreshError::Storage {
            message: e.to_string(),
        })?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let stamp = format_timestamp(now_ms);
        let touched = stamp_node(&mut manifest.root, id, &stamp, now_ms);
        if !touched {
            // Concurrent delete between step 1 and now. Treat as
            // success — the entries file we just wrote is harmless
            // garbage that the next GC pass will clean up.
            return Err(RefreshError::InvalidId);
        }
        manifest
            .save(&state.paths)
            .map_err(|e| RefreshError::Storage {
                message: e.to_string(),
            })?;
        find_node(&manifest.root, id).unwrap_or(snapshot.clone())
    };

    // Step 5: tell the UI. Both events match the Electron broadcast
    // names so the existing renderer subscribers fire unchanged.
    let _ = app.emit(
        "hosts_refreshed",
        json!({ "_args": [updated_snapshot.clone()] }),
    );
    if content_changed && emit_content_changed {
        let _ = app.emit("hosts_content_changed", json!({ "_args": [id] }));
    }

    // 刷新成功通知：用 Step 4 锁内重读的最新配置推送（防竞态——
    // 用户可能正在切换渠道或增删 webhook）。脚本方案退出码非 0 时
    // 按失败推送，附加退出码说明。
    if let Some(detail) = script_failure_detail {
        crate::webhook::notify_download_outcome(app, state, &updated_snapshot, false, &detail);
    } else if refresh_success_notify {
        crate::webhook::notify_download_outcome(app, state, &updated_snapshot, true, "");
    }

    if content_changed {
        Ok(RefreshOutcome::Updated {
            node: updated_snapshot,
        })
    } else {
        Ok(RefreshOutcome::Unchanged {
            node: updated_snapshot,
        })
    }
}

/// Refresh every remote node in the manifest. Failures are collected
/// per-node and returned alongside successes so the caller (renderer
/// or background scanner) can decide what to do.
pub async fn refresh_all<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
) -> Vec<(String, Result<RefreshOutcome, RefreshError>)> {
    let manifest = match Manifest::load(&state.paths) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("manifest load failed: {e}");
            return Vec::new();
        }
    };
    let ids = collect_remote_ids(&manifest.root);
    refresh_many(app, state, ids).await
}

async fn refresh_many<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    ids: Vec<String>,
) -> Vec<(String, Result<RefreshOutcome, RefreshError>)> {
    let mut results = Vec::with_capacity(ids.len());
    let mut changed_ids = Vec::new();
    for id in ids {
        let outcome = refresh_one_inner(app, state, &id, false).await;
        if matches!(&outcome, Ok(RefreshOutcome::Updated { .. })) {
            changed_ids.push(id.clone());
        }
        if let Err(e) = &outcome {
            // Auto-refresh failures are otherwise invisible (log-only).
            // Broadcast an event so the UI can distinguish "refresh ran
            // but failed" from "refresh never ran".
            let mut v = e.clone().into_renderer_value();
            if let Some(obj) = v.as_object_mut() {
                obj.insert("id".to_string(), json!(id.clone()));
            }
            let _ = app.emit("hosts_refresh_failed", json!({ "_args": [v] }));
        }
        results.push((id, outcome));
    }
    emit_content_changed_batch(app, &changed_ids);
    results
}

fn emit_content_changed_batch<R: Runtime>(app: &AppHandle<R>, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let _ = app.emit("hosts_content_changed_batch", json!({ "_args": [ids] }));
}

fn log_refresh_errors(results: &[(String, Result<RefreshOutcome, RefreshError>)]) {
    for (id, outcome) in results {
        if let Err(e) = outcome {
            log::warn!("{id}: {e:?}");
        }
    }
}

// ---- background scanner ----------------------------------------------------

/// Spawn the background scanner. After the initial startup delay it
/// runs `scan_once` (refreshing every remote node whose
/// `refresh_interval` has elapsed), then sleeps *until the earliest
/// remaining due time* rather than a fixed 60s — so a custom 10s
/// interval actually fires about every 10s. Returns a flag the caller
/// can flip to false to ask the scanner to exit on its next wake —
/// currently unused but lets us avoid a stranded task if the bootstrap
/// path needs it later.
pub fn start_background_scanner<R: Runtime>(app: AppHandle<R>) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_task = stop.clone();
    tauri::async_runtime::spawn(async move {
        // First tick after a small delay so the renderer's startup
        // burst (manifest reload, config push) doesn't compete with a
        // potentially-blocking HTTP fan-out.
        tokio::time::sleep(Duration::from_secs(5)).await;
        if stop_for_task.load(Ordering::Relaxed) {
            return;
        }
        if should_refresh_all_on_startup(&app) {
            let state_guard = app.state::<AppState>();
            let results = refresh_all(&app, state_guard.inner()).await;
            log_refresh_errors(&results);
            let _ = app.emit("reload_list", json!({ "_args": [] }));
        }
        loop {
            if stop_for_task.load(Ordering::Relaxed) {
                break;
            }
            scan_once(&app).await;
            // Sleep until the earliest next due moment — or wake earlier
            // when the user changes the list (toggles a scheme on, edits
            // an interval): `set_list` calls refresh_wake.notify_one(),
            // so an enable is picked up within milliseconds instead of
            // waiting out the (up to 60s) idle poll.
            let delay = next_scan_delay(&app).await;
            let state_guard = app.state::<AppState>();
            let wake = state_guard.refresh_wake.notified();
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = wake => {}
            }
        }
    });
    stop
}

/// How long the scanner should sleep before its next wake: the
/// remaining time until the *earliest* remote node becomes due,
/// clamped to `[SCAN_MIN_WAKE, SCAN_INTERVAL]`, or `SCAN_INTERVAL`
/// when no node will ever be due.
async fn next_scan_delay<R: Runtime>(app: &AppHandle<R>) -> Duration {
    let state_guard = app.state::<AppState>();
    let manifest = match Manifest::load(&state_guard.paths) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("manifest load failed: {e}");
            return SCAN_INTERVAL;
        }
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    let failures = state_guard
        .refresh_failures
        .lock()
        .expect("refresh failures mutex poisoned");
    scan_delay_from_wait(next_due_wait_ms(&manifest.root, now_ms, &failures))
}

/// Milliseconds until the nearest due remote node, or `None` when no
/// node has a due time (no remote nodes at all, every interval is 0,
/// or no usable URL). Mirrors the eligibility rules of
/// [`collect_due_remote_ids`].
fn next_due_wait_ms(
    nodes: &[Value],
    now_ms: i64,
    failures: &HashMap<String, RefreshFailureRecord>,
) -> Option<i64> {
    let mut earliest: Option<i64> = None;
    walk_remote(nodes, &mut |node| {
        // 关闭（on !== true）的方案不参与自动刷新，也不占用唤醒节奏
        if !is_enabled(node) {
            return;
        }
        let interval_sec = node
            .get("refresh_interval")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if interval_sec <= 0 {
            return;
        }
        let url_ok = node
            .get("url")
            .and_then(Value::as_str)
            .map(|u| {
                u.starts_with("http://") || u.starts_with("https://") || u.starts_with("file://")
            })
            .unwrap_or(false);
        if !url_ok {
            return;
        }
        // 失败节流中（已重试一次、周期未结束）的方案不占用唤醒节奏
        let throttled = is_failure_throttled(
            node.get("id")
                .and_then(Value::as_str)
                .and_then(|id| failures.get(id)),
            now_ms,
            interval_sec,
        );
        if throttled {
            return;
        }
        let last_ms = node
            .get("last_refresh_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        // Never refreshed → already due (0). Otherwise: remaining time
        // until interval_sec elapses since last_refresh_ms.
        let wait_ms = if last_ms == 0 {
            0
        } else {
            (interval_sec * 1000).saturating_sub(now_ms - last_ms)
        };
        earliest = Some(earliest.map_or(wait_ms, |e| e.min(wait_ms)));
    });
    earliest
}

/// Convert a raw "milliseconds until next due" value into the actual
/// sleep duration, enforcing the minimum-wake floor (no busy loops)
/// and the maximum poll cap.
fn scan_delay_from_wait(wait_ms: Option<i64>) -> Duration {
    match wait_ms {
        Some(w) => Duration::from_millis(w.max(0) as u64).clamp(SCAN_MIN_WAKE, SCAN_INTERVAL),
        None => SCAN_INTERVAL,
    }
}

async fn scan_once<R: Runtime>(app: &AppHandle<R>) {
    let state_guard = app.state::<AppState>();
    let state = state_guard.inner();
    let manifest = match Manifest::load(&state.paths) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("manifest load failed: {e}");
            return;
        }
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    let due_ids = {
        // 块作用域：guard 在 collect 后立即释放，不能跨后续 await 存活
        // （std MutexGuard 不是 Send，跨 await 会让扫描器 future 不 Send）。
        let mut failures = state
            .refresh_failures
            .lock()
            .expect("refresh failures mutex poisoned");
        collect_due_remote_ids(&manifest.root, now_ms, &mut failures)
    };
    if due_ids.is_empty() {
        return;
    }
    let results = refresh_many(app, state, due_ids).await;
    log_refresh_errors(&results);
    // Mirror the Electron `broadcast(events.reload_list)` at the end
    // of every scan so List components rerun loadHostsData.
    let _ = app.emit("reload_list", json!({ "_args": [] }));
}

fn should_refresh_all_on_startup<R: Runtime>(app: &AppHandle<R>) -> bool {
    let state_guard = app.state::<AppState>();
    state_guard
        .config
        .lock()
        .map(|cfg| cfg.refresh_remote_hosts_on_startup)
        .unwrap_or(false)
}

// ---- fetch -----------------------------------------------------------------

/// 读取远程方案上的 TLS 覆盖设置（均可选）。
fn node_tls_options(node: &Value) -> (Option<&str>, bool) {
    let ca_pem = node.get("custom_ca_pem").and_then(Value::as_str);
    let skip_verify = node
        .get("skip_tls_verify")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (ca_pem, skip_verify)
}

async fn fetch_remote(
    url: &str,
    state: &AppState,
    node: &Value,
) -> Result<String, RefreshError> {
    if let Some(stripped) = url.strip_prefix("file://") {
        return read_file_url(stripped, url);
    }

    let (ca_pem, skip_verify) = node_tls_options(node);
    let client = http::build_client_with_tls(state, ca_pem, skip_verify)
        .map_err(|message| RefreshError::Fetch { message })?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| RefreshError::Fetch {
            message: e.to_string(),
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(RefreshError::Fetch {
            message: format!("HTTP {}", status.as_u16()),
        });
    }
    http::response_text_with_limit(response, http::MAX_REMOTE_HOSTS_BYTES)
        .await
        .map_err(|message| RefreshError::Fetch { message })
}

/// Resolve the path part of a `file://` URL.
///
/// Uses the URL parser so percent escapes (`%20`, UTF-8 paths), the optional
/// `localhost` host and Windows drive letters (`/C:/x` → `C:\x`) are handled
/// the same way on every platform. Returns `None` for anything that is not a
/// plain local path (a remote host, or a query/fragment) — callers treat that
/// as an unreadable source instead of guessing.
pub(crate) fn local_file_url_path(stripped: &str) -> Option<PathBuf> {
    // `stripped` is the URL without the "file://" prefix.
    let url = reqwest::Url::parse(&format!("file://{stripped}")).ok()?;
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let host = url.host_str().unwrap_or("");
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    if let Ok(path) = url.to_file_path() {
        return Some(path);
    }
    // Windows 上 `file:///tmp/x` 没有盘符，`to_file_path` 会拒绝。此时按
    // URL path 直接使用，保持旧的 Unix 风格路径行为（含百分号转义）。
    let path = crate::script_trigger::percent_decode(url.path());
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

fn read_file_url(stripped: &str, original: &str) -> Result<String, RefreshError> {
    let path = local_file_url_path(stripped).ok_or_else(|| RefreshError::Fetch {
        message: format!("{original}: not a local file path"),
    })?;
    // 编码感知读取：BOM / UTF-8 / GBK 都能正确解码（中文注释不再乱码）。
    crate::hosts_text::read_text_file(&path, http::MAX_REMOTE_HOSTS_BYTES).map_err(|message| {
        RefreshError::Fetch {
            message: format!("{original}: {message}"),
        }
    })
}

/// Download-type scheme (as_hosts = false + configured save_path):
/// stream the payload to `<target>.part` and atomically rename it over
/// the target on success, so a large / binary file is written
/// incrementally (no whole-body buffering) and a failed download never
/// leaves a half-written file at the target path. No artificial size
/// cap; the default request timeout applies.
async fn download_to_file(
    url: &str,
    save_path: &str,
    state: &AppState,
    node: &Value,
) -> Result<(), RefreshError> {
    let target = PathBuf::from(save_path);

    if let Some(stripped) = url.strip_prefix("file://") {
        let src = local_file_url_path(stripped).ok_or_else(|| RefreshError::Fetch {
            message: format!("{url}: not a local file path"),
        })?;
        return copy_file_download(&src, &target).map_err(|message| RefreshError::Fetch {
            message,
        });
    }

    let (ca_pem, skip_verify) = node_tls_options(node);
    let client = http::build_download_client_with_tls(state, ca_pem, skip_verify)
        .map_err(|message| RefreshError::Fetch { message })?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| RefreshError::Fetch {
            message: e.to_string(),
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(RefreshError::Fetch {
            message: format!("HTTP {}", status.as_u16()),
        });
    }

    let target_desc = target.display().to_string();
    let part = part_of(&target);
    let mut file = open_part_file(&target).map_err(|message| RefreshError::Fetch { message })?;
    let result = stream_response_to_part(&mut response, &mut file, &target_desc).await;
    drop(file);
    match result {
        Ok(()) => finalize_part_file(&part, &target)
            .map_err(|message| RefreshError::Fetch { message }),
        Err(message) => {
            abort_part_file(&part);
            Err(RefreshError::Fetch { message })
        }
    }
}

fn part_of(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!("{name}.part"))
}

/// Open `<target>.part` for streaming writes; parent dirs are created
/// on demand.
fn open_part_file(target: &Path) -> Result<std::fs::File, String> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
    }
    let part = part_of(target);
    std::fs::File::create(&part)
        .map_err(|e| format!("failed to create {}: {e}", part.display()))
}

/// Atomically replace `target` with the completed `.part` file. Windows
/// `rename` cannot overwrite an existing file, so fall back to
/// remove-then-rename there.
fn finalize_part_file(part: &Path, target: &Path) -> Result<(), String> {
    if std::fs::rename(part, target).is_err() {
        let _ = std::fs::remove_file(target);
        std::fs::rename(part, target).map_err(|e| {
            format!(
                "failed to move {} to {}: {e}",
                part.display(),
                target.display()
            )
        })?;
    }
    Ok(())
}

fn abort_part_file(part: &Path) {
    let _ = std::fs::remove_file(part);
}

/// Stream every response chunk into the part file, flushing at the end.
async fn stream_response_to_part(
    response: &mut reqwest::Response,
    file: &mut std::fs::File,
    target_desc: &str,
) -> Result<(), String> {
    use std::io::Write;
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        file.write_all(&chunk)
            .map_err(|e| format!("failed to write {target_desc}: {e}"))?;
    }
    file.flush()
        .map_err(|e| format!("failed to flush {target_desc}: {e}"))?;
    Ok(())
}

/// `file://` download: copy the local source to the target through the
/// same staged (.part → rename) path.
fn copy_file_download(src: &Path, target: &Path) -> Result<(), String> {
    let part = part_of(target);
    let mut file = open_part_file(target)?;
    {
        use std::io::Write;
        let mut input = std::fs::File::open(src)
            .map_err(|e| format!("read {}: {e}", src.display()))?;
        std::io::copy(&mut input, &mut file)
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), target.display()))?;
        file.flush()
            .map_err(|e| format!("failed to flush {}: {e}", target.display()))?;
    }
    drop(file);
    finalize_part_file(&part, target)
}

// ---- PowerShell script trigger --------------------------------------------

/// Hard timeout for a trigger-script run. Generous enough for scripts
/// that do real work (package managers, network calls), while still
/// bounding a runaway script so the refresh scanner never stalls on it.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);
/// Per-stream output cap for the editor preview; longer output is
/// truncated with a marker so a chatty script can't flood the entries
/// store or the editor.
const SCRIPT_OUTPUT_CAP: usize = 1 << 20; // 1 MiB

/// Result of a completed script run.
struct ScriptRun {
    /// Exit code 0 → success.
    success: bool,
    /// Numeric exit code; -1 when the process died without one.
    exit_code: i32,
    stdout: String,
    stderr: String,
    duration_ms: u64,
}

/// Execute a local script file (`.ps1` / `.bat` / `.cmd`) as a
/// trigger-type run: the script runs with stdin closed, stdout/stderr
/// captured, launched hidden (no console window flash) and killed on
/// timeout / drop.
///
/// `work_dir` selects the process working directory — the directory
/// where relative-path files the script generates (its "产物") land.
/// `None` (or an unusable value) falls back to the script's own folder.
async fn run_script_trigger(path: &Path, work_dir: Option<&Path>) -> Result<ScriptRun, String> {
    if !path.exists() {
        return Err(format!("script not found: {}", path.display()));
    }
    let cwd = resolve_script_work_dir(path, work_dir);
    let now = std::time::Instant::now();
    let child = spawn_script(path, &cwd)
        .map_err(|e| format!("failed to execute {}: {e}", path.display()))?;
    let wait = child.wait_with_output();
    match timeout(SCRIPT_TIMEOUT, wait).await {
        Ok(Ok(output)) => Ok(ScriptRun {
            success: output.status.success(),
            exit_code: output.status.code().unwrap_or(-1),
            stdout: truncate_output(&output.stdout),
            stderr: truncate_output(&output.stderr),
            duration_ms: now.elapsed().as_millis() as u64,
        }),
        Ok(Err(e)) => Err(format!("failed to wait for script: {e}")),
        Err(_elapsed) => {
            // `wait_with_output` already moved the child, so we can't
            // kill it from here directly — `spawn_script` sets
            // `kill_on_drop(true)` so Tokio terminates the process when
            // the future is dropped at the end of this arm (same
            // pattern as hosts_apply::cmd_runner).
            Err(format!(
                "script timed out after {}s",
                SCRIPT_TIMEOUT.as_secs()
            ))
        }
    }
}

/// Pick the script's working directory. User-specified `work_dir` wins
/// (created on demand); when it is missing / not a directory / empty,
/// fall back to the script's own parent directory so generated files
/// land next to the `.ps1` itself.
fn resolve_script_work_dir(path: &Path, work_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = work_dir {
        if !dir.as_os_str().is_empty() {
            if dir.exists() && !dir.is_dir() {
                log::warn!(
                    "script work dir {} is not a directory; falling back to script folder",
                    dir.display()
                );
            } else {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    log::warn!("failed to create script work dir {}: {e}", dir.display());
                }
                return dir.to_path_buf();
            }
        }
    }
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Decode script output bytes into UTF-8 text. PowerShell 5.x on
/// non-UTF-8 locales writes OEM-codepage bytes (GBK on zh-CN) unless
/// forced to UTF-8 — try strict UTF-8 first, then decode as GBK
/// (covers CP936 / GB18030), and finally fall back to lossy UTF-8 so a
/// garbled stream never panics or returns an error.
fn decode_script_bytes(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let (text, _, had_errors) = encoding_rs::GBK.decode(bytes);
    if !had_errors {
        return text.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Cap the decoded output to `SCRIPT_OUTPUT_CAP` characters (by char
/// count, so multi-byte CJK text is never split mid-character) with a
/// truncation marker.
fn truncate_output(bytes: &[u8]) -> String {
    let text = decode_script_bytes(bytes);
    if text.chars().count() <= SCRIPT_OUTPUT_CAP {
        return text;
    }
    let cut: String = text.chars().take(SCRIPT_OUTPUT_CAP).collect();
    format!("{cut}\n… [output truncated]")
}

/// Launch the script with the platform's PowerShell. Windows uses the
/// inbox `powershell.exe` (ExecutionPolicy Bypass so user scripts run
/// without elevation) wrapped in a `-Command` that forces UTF-8 output
/// and preserves the script's exit code; batch files (`.bat`/`.cmd`)
/// run under `cmd.exe` hidden. Elsewhere `pwsh` (UTF-8 by default)
/// must be on PATH for `.ps1`; batch files are Windows-only. All run
/// with `cwd` as working directory.
#[cfg(target_os = "windows")]
fn spawn_script(path: &Path, cwd: &Path) -> std::io::Result<tokio::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if is_batch_script(path) {
        // cmd /d /c call <path>：call 会正确解析带引号的批处理路径
        // （cmd /s /c 直接传含空格的路径会被空格截断），路径由 tokio
        // 按 argv 规则自动加引号。退出码 = 批处理的 errorlevel。
        return TokioCommand::new("cmd")
            .arg("/d")
            .arg("/c")
            .arg("call")
            .arg(path)
            .current_dir(cwd)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn();
    }
    // 强制 UTF-8 输出，避免中文 Windows 上 PS 5.1 以 GBK 写管道导致乱码；
    // `exit $LASTEXITCODE` 保持脚本退出码（-Command 单独跑退出码会变 1）。
    // 路径用单引号包裹，内嵌单引号翻倍转义。
    let escaped = path.to_string_lossy().replace('\'', "''");
    let command = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; & '{escaped}'; exit $LASTEXITCODE"
    );
    TokioCommand::new("powershell.exe")
        .arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-Command")
        .arg(command)
        .current_dir(cwd)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

#[cfg(not(target_os = "windows"))]
fn spawn_script(path: &Path, cwd: &Path) -> std::io::Result<tokio::process::Child> {
    if is_batch_script(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "batch files are only supported on Windows",
        ));
    }
    TokioCommand::new("pwsh")
        .arg("-NoProfile")
        .arg("-File")
        .arg(path)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

/// Is this a Windows batch file (`.bat` / `.cmd`)?
fn is_batch_script(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("bat" | "cmd")
    )
}

/// Compose the editor-facing preview text for a script run: a small
/// header with the script path / timing / exit status, then the
/// captured stdout and stderr sections.
fn format_script_run_output(url: &str, run: &ScriptRun) -> String {
    let status = if run.success {
        format!("success (exit code {})", run.exit_code)
    } else {
        format!("failed (exit code {})", run.exit_code)
    };
    let mut out = String::new();
    out.push_str("# ==== Script trigger run ====\n");
    out.push_str(&format!("# URL: {url}\n"));
    out.push_str(&format!(
        "# Finished: {}\n",
        format_timestamp(chrono::Utc::now().timestamp_millis())
    ));
    out.push_str(&format!("# Status: {status}\n"));
    out.push_str(&format!(
        "# Elapsed: {:.2}s\n",
        run.duration_ms as f64 / 1000.0
    ));
    if !run.stdout.is_empty() {
        out.push_str("\n--- stdout ---\n");
        out.push_str(&run.stdout);
        if !run.stdout.ends_with('\n') {
            out.push('\n');
        }
    }
    if !run.stderr.is_empty() {
        out.push_str("\n--- stderr ---\n");
        out.push_str(&run.stderr);
        if !run.stderr.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Write the mirror copy of a remote hosts entry to the user-configured
/// `save_path`. The content is normalized to LF (same invariant as the
/// internal entries store), parent directories are created on demand,
/// and an unmodified file is left untouched so repeated scan ticks
/// don't churn its mtime.
fn write_save_copy(save_path: &str, content: &str) -> Result<(), String> {
    let path = Path::new(save_path);
    let normalized = entries::normalize_to_lf(content);

    let existing = std::fs::read_to_string(path).unwrap_or_default();
    if existing == normalized {
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("failed to create directory {}: {e}", parent.display())
            })?;
        }
    }

    std::fs::write(path, normalized.as_bytes())
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

// ---- tree helpers ----------------------------------------------------------

fn find_node(nodes: &[Value], id: &str) -> Option<Value> {
    for node in nodes {
        if node.get("id").and_then(Value::as_str) == Some(id) {
            return Some(node.clone());
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            if let Some(found) = find_node(children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// 防止 `set_list` 用陈旧的前端数据覆盖较新的刷新时间戳。
///
/// 背景：手动刷新成功后，前端主树（`hostsData.list`）里该节点的
/// `last_refresh_ms` 可能仍是旧值；若随后任一次 `set_list` 全量保存
/// 把旧值写回磁盘，扫描器会误判该节点再次到期并重复刷新（「刷新
/// 成功后还会再次刷新」）。此保护在保存前把磁盘上更新的
/// `last_refresh` / `last_refresh_ms` 恢复到 `new_root` 的对应节点
/// —— 只增不降，磁盘没有的节点（新建）不受影响。
pub fn protect_last_refresh_against_stale(disk_root: &[Value], new_root: &mut [Value]) {
    for node in new_root.iter_mut() {
        if node.get("type").and_then(Value::as_str) == Some("remote") {
            if let Some(node_id) = node.get("id").and_then(Value::as_str) {
                if let Some(disk) = find_node(disk_root, node_id) {
                    if let Some(dms) = disk.get("last_refresh_ms").and_then(Value::as_i64) {
                        let new_ms = node.get("last_refresh_ms").and_then(Value::as_i64);
                        if new_ms.is_none_or(|n| n < dms) {
                            if let Some(obj) = node.as_object_mut() {
                                obj.insert("last_refresh_ms".to_string(), json!(dms));
                                if let Some(ts) = disk.get("last_refresh") {
                                    if !ts.is_null() {
                                        obj.insert("last_refresh".to_string(), ts.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            protect_last_refresh_against_stale(disk_root, children);
        }
    }
}

fn stamp_node(nodes: &mut [Value], id: &str, ts_str: &str, ts_ms: i64) -> bool {
    for node in nodes.iter_mut() {
        if node.get("id").and_then(Value::as_str) == Some(id) {
            if let Some(obj) = node.as_object_mut() {
                obj.insert("last_refresh".to_string(), json!(ts_str));
                obj.insert("last_refresh_ms".to_string(), json!(ts_ms));
                return true;
            }
        }
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            if stamp_node(children, id, ts_str, ts_ms) {
                return true;
            }
        }
    }
    false
}

fn collect_remote_ids(nodes: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    walk_remote(nodes, &mut |node| {
        // 与 aggregate.rs 的约定一致：只有启用的（on === true）方案
        // 才参与自动刷新；开关关闭的方案不再被扫描器触碰。
        if is_enabled(node) {
            if let Some(id) = node.get("id").and_then(Value::as_str) {
                out.push(id.to_string());
            }
        }
    });
    out
}

/// 失败节流判定：该节点已重试过一次且周期（interval）尚未结束 → 节流
/// （跳过自动刷新）。`retried=false`（首次失败后）总是放行，留一次重试
/// 机会；记录过期（超过 interval）也放行，由 collect 解锁新周期。
fn is_failure_throttled(
    record: Option<&RefreshFailureRecord>,
    now_ms: i64,
    interval_sec: i64,
) -> bool {
    match record {
        None => false,
        Some(rec) => rec.retried && now_ms - rec.first_failed_ms < interval_sec * 1000,
    }
}

fn collect_due_remote_ids(
    nodes: &[Value],
    now_ms: i64,
    failures: &mut HashMap<String, RefreshFailureRecord>,
) -> Vec<String> {
    let mut out = Vec::new();
    walk_remote(nodes, &mut |node| {
        if !is_enabled(node) {
            return;
        }
        let interval_sec = node
            .get("refresh_interval")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if interval_sec <= 0 {
            return;
        }
        // Accept any URL the manual refresh path can fetch — http,
        // https and file. Electron's cron skipped file:// URLs but
        // that was an oversight: local reads are cheap and "auto
        // refresh from a file watched on disk" is a real workflow.
        let url_ok = node
            .get("url")
            .and_then(Value::as_str)
            .map(|u| {
                u.starts_with("http://") || u.starts_with("https://") || u.starts_with("file://")
            })
            .unwrap_or(false);
        if !url_ok {
            return;
        }
        // 失败节流：已重试一次且周期未结束 → 跳过；周期已结束 →
        // 清除记录放行（本次失败将开启新一段「首败 → 重试一次」）。
        if let Some(id) = node.get("id").and_then(Value::as_str) {
            if let Some(rec) = failures.get(id) {
                if is_failure_throttled(Some(rec), now_ms, interval_sec) {
                    return;
                }
                if rec.retried {
                    failures.remove(id);
                }
            }
        }
        let last_ms = node
            .get("last_refresh_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let due = last_ms == 0 || (now_ms - last_ms) / 1000 >= interval_sec;
        if due {
            if let Some(id) = node.get("id").and_then(Value::as_str) {
                out.push(id.to_string());
            }
        }
    });
    out
}

fn walk_remote(nodes: &[Value], visit: &mut impl FnMut(&Value)) {
    for node in nodes {
        if node.get("type").and_then(Value::as_str) == Some("remote") {
            visit(node);
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            walk_remote(children, visit);
        }
    }
}

/// A remote node participates in *automatic* refresh only when it is
/// enabled (`on === true`). Mirrors the inclusion rule in
/// `hosts_apply::aggregate` (`on` missing → not enabled), so a scheme
/// that is switched off is neither applied to the system hosts nor
/// auto-refreshed. Manual refresh (`refresh_one`) is unaffected.
fn is_enabled(node: &Value) -> bool {
    node.get("on").and_then(Value::as_bool) == Some(true)
}

fn format_timestamp(ms: i64) -> String {
    // Mirror the Electron `dayjs().format('YYYY-MM-DD HH:mm:ss')`
    // shape so renderer code that displays last_refresh as-is keeps
    // looking the same.
    chrono::DateTime::<chrono::Local>::from(
        std::time::UNIX_EPOCH + Duration::from_millis(ms as u64),
    )
    .format("%Y-%m-%d %H:%M:%S")
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Mutex;

    use crate::storage::{manifest::Manifest, AppConfig, V5Paths};

    fn temp_app_state() -> AppState {
        let root = std::env::temp_dir().join(format!(
            "swh-refresh-guard-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = V5Paths::under(root);
        paths.ensure_dirs().unwrap();
        AppState {
            paths,
            config: Mutex::new(AppConfig::default()),
            store_lock: Mutex::new(()),
            config_write_lock: Mutex::new(()),
            update_check_lock: tokio::sync::Mutex::new(()),
            is_will_quit: AtomicBool::new(false),
            last_geometry_persist_ms: AtomicU64::new(0),
            refresh_wake: tokio::sync::Notify::new(),
            inflight_refreshes: Mutex::new(HashSet::new()),
            refresh_failures: Mutex::new(HashMap::new()),
            find_generation: AtomicU64::new(0),
            data_dir_recovery: None,
        }
    }

    fn tree() -> Vec<Value> {
        // Mixed types under a folder so the walk_remote / find_node /
        // stamp_node passes are exercised against realistic shapes.
        // Remote nodes carry `on: true` so the automatic-refresh
        // eligibility tests exercise them.
        json!([
            { "id": "local-1", "type": "local", "on": true },
            {
                "id": "folder-a",
                "type": "folder",
                "children": [
                    {
                        "id": "remote-1",
                        "type": "remote",
                        "on": true,
                        "url": "https://example.com/hosts",
                        "refresh_interval": 60,
                        "last_refresh_ms": 0,
                    },
                    {
                        "id": "remote-2",
                        "type": "remote",
                        "on": true,
                        "url": "https://example.com/other",
                        "refresh_interval": 60,
                        "last_refresh_ms": 1_000,
                    },
                    {
                        "id": "remote-no-interval",
                        "type": "remote",
                        "on": true,
                        "url": "https://example.com/never",
                        "refresh_interval": 0,
                        "last_refresh_ms": 0,
                    },
                    {
                        "id": "remote-bad-scheme",
                        "type": "remote",
                        "on": true,
                        "url": "ftp://nope.example.com/hosts",
                        "refresh_interval": 60,
                        "last_refresh_ms": 0,
                    },
                    {
                        "id": "remote-off",
                        "type": "remote",
                        "on": false,
                        "url": "https://example.com/off",
                        "refresh_interval": 60,
                        "last_refresh_ms": 0,
                    },
                ]
            },
            {
                "id": "remote-file",
                "type": "remote",
                "on": true,
                "url": "file:///tmp/hosts",
                "refresh_interval": 60,
                "last_refresh_ms": 0,
            },
        ])
        .as_array()
        .cloned()
        .unwrap()
    }

    #[test]
    fn inflight_guard_skips_second_acquire_until_drop() {
        // 并发去重语义：同一 id 第二个 acquire 返回 None（跳过刷新），
        // 第一个 guard drop 后可重新获取；不同 id 互不影响。
        let state = temp_app_state();
        let _g1 = InflightGuard::acquire(&state, "r1").expect("first acquire");
        assert!(
            InflightGuard::acquire(&state, "r1").is_none(),
            "same id while in flight must be skipped"
        );
        let _g2 = InflightGuard::acquire(&state, "r2").expect("other id");
        drop(_g1);
        assert!(
            InflightGuard::acquire(&state, "r1").is_some(),
            "re-acquire after drop"
        );
        drop(_g2);
    }

    #[test]
    fn local_file_url_path_resolves_escapes_and_rejects_remote_hosts() {
        let plain = local_file_url_path("/tmp/hosts").expect("plain path");
        assert!(plain.ends_with("hosts"));

        let localhost = local_file_url_path("localhost/tmp/hosts").expect("localhost form");
        assert!(localhost.ends_with("hosts"));

        // 百分号转义：空格与中文（UTF-8）必须解码。
        let escaped =
            local_file_url_path("/tmp/a%20b/%E4%B8%AD%E6%96%87.hosts").expect("percent escapes");
        assert_eq!(
            escaped.file_name().and_then(|n| n.to_str()),
            Some("中文.hosts")
        );
        assert_eq!(
            escaped.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
            Some("a b")
        );

        // 远程主机、查询串与片段不是本地路径。
        assert!(local_file_url_path("example.com/hosts").is_none());
        assert!(local_file_url_path("/tmp/hosts?raw=1").is_none());
        assert!(local_file_url_path("/tmp/hosts#top").is_none());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn local_file_url_path_maps_windows_drive_letters() {
        let path =
            local_file_url_path("/C:/Windows/System32/drivers/etc/hosts").expect("drive letter");
        assert_eq!(
            path.to_string_lossy(),
            "C:\\Windows\\System32\\drivers\\etc\\hosts"
        );
    }

    #[test]
    fn protect_last_refresh_restores_newer_disk_stamp_only() {
        // 只增不降：旧值恢复磁盘新值、缺失值补回、新建节点（磁盘无）
        // 不动、比磁盘更新的值保留。
        let disk: Vec<Value> = json!([
            { "id": "r1", "type": "remote", "last_refresh": "2026-09-29 10:00:00", "last_refresh_ms": 1000 },
            { "id": "folder", "type": "folder", "children": [
                { "id": "r2", "type": "remote", "last_refresh": "T2", "last_refresh_ms": 2000 },
            ]},
        ])
        .as_array()
        .cloned()
        .unwrap();

        let mut incoming: Vec<Value> = json!([
            // 旧值（500 < 1000）→ 恢复磁盘的 1000
            { "id": "r1", "type": "remote", "last_refresh": "stale", "last_refresh_ms": 500 },
            // 磁盘没有该 id → 不动
            { "id": "r-new", "type": "remote", "last_refresh_ms": 3000 },
            // 更晚的合法数据 → 保留（不降）
            { "id": "r3", "type": "remote", "last_refresh_ms": 9000 },
            // 嵌套节点缺失 last_refresh_ms → 补回磁盘值
            { "id": "folder", "type": "folder", "children": [
                { "id": "r2", "type": "remote" },
            ]},
        ])
        .as_array()
        .cloned()
        .unwrap();

        protect_last_refresh_against_stale(&disk, &mut incoming);

        let r1 = find_node(&incoming, "r1").unwrap();
        assert_eq!(r1.get("last_refresh_ms").and_then(Value::as_i64), Some(1000));
        assert_eq!(
            r1.get("last_refresh").and_then(Value::as_str),
            Some("2026-09-29 10:00:00")
        );
        let r_new = find_node(&incoming, "r-new").unwrap();
        assert_eq!(
            r_new.get("last_refresh_ms").and_then(Value::as_i64),
            Some(3000),
            "new node must be untouched"
        );
        let r3 = find_node(&incoming, "r3").unwrap();
        assert_eq!(
            r3.get("last_refresh_ms").and_then(Value::as_i64),
            Some(9000),
            "newer value must be kept"
        );
        let r2 = find_node(&incoming, "r2").unwrap();
        assert_eq!(r2.get("last_refresh_ms").and_then(Value::as_i64), Some(2000));
        assert_eq!(r2.get("last_refresh").and_then(Value::as_str), Some("T2"));
    }

    #[test]
    fn stale_set_list_does_not_regress_last_refresh_ms() {
        // 端到端链路模拟（真实 manifest 文件往返）：
        // 刷新成功 stamp 新值 → 前端全量 set_list 携带旧值 → 保护后磁盘
        // 时间戳不回退 → 扫描器不误判到期（不再造成「刷新后又刷」）。
        let root = std::env::temp_dir().join(format!(
            "swh-protect-e2e-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = V5Paths::under(root.clone());
        paths.ensure_dirs().unwrap();

        // 1. 初始 manifest：r1 interval=60s，从未刷新
        let initial = Manifest {
            format: "switchhosts-data".to_string(),
            schema_version: 1,
            root: vec![json!({
                "id": "r1", "type": "remote", "on": true,
                "url": "file:///tmp/hosts", "refresh_interval": 60,
                "last_refresh_ms": 0,
            })],
        };
        initial.save(&paths).unwrap();

        // 2. 模拟刷新成功（refresh_one Step 4 的 stamp 路径）
        let mut m = Manifest::load(&paths).unwrap();
        stamp_node(&mut m.root, "r1", "2026-09-29 10:00:00", 1_000_000);
        m.save(&paths).unwrap();

        // 3. 前端全量 set_list：携带陈旧 last_refresh_ms=100
        let mut incoming = vec![json!({
            "id": "r1", "type": "remote", "on": true,
            "url": "file:///tmp/hosts", "refresh_interval": 60,
            "last_refresh": "old", "last_refresh_ms": 100,
        })];
        let disk = Manifest::load(&paths).unwrap();
        protect_last_refresh_against_stale(&disk.root, &mut incoming);
        let mut m2 = disk;
        m2.root = incoming;
        m2.save(&paths).unwrap();

        // 4. 磁盘时间戳保持刷新后的新值
        let after = Manifest::load(&paths).unwrap();
        let node = find_node(&after.root, "r1").unwrap();
        assert_eq!(
            node.get("last_refresh_ms").and_then(Value::as_i64),
            Some(1_000_000),
            "stale set_list must not regress last_refresh_ms"
        );
        assert_eq!(
            node.get("last_refresh").and_then(Value::as_str),
            Some("2026-09-29 10:00:00")
        );

        // 5. 20s 后扫描器判定：interval=60s 尚未到期 → 不重复刷新
        let due = collect_due_remote_ids(&after.root, 1_000_000 + 20_000, &mut HashMap::new());
        assert!(
            !due.iter().any(|id| id == "r1"),
            "stale set_list must not re-due the node"
        );

        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn concurrent_refresh_guard_runs_script_once() {
        // 端到端：两个并发调用者同时刷新同一脚本触发方案，guard 保证
        // 脚本只执行一次（修复前会执行两次）。counter.bat 每次运行
        // 追加一行到 counter.txt。
        let root = std::env::temp_dir().join(format!(
            "swh-guard-e2e-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("counter.bat");
        std::fs::write(&script, "@echo off\r\necho run>>counter.txt\r\nexit /b 0\r\n").unwrap();

        let state = temp_app_state();
        let script = script.clone();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                // A 先拿到 guard（50ms 内完成脚本）；B 在 A 执行期间 acquire →
                // 返回 None → 跳过执行（模拟 refresh_one_inner 的 Unchanged）。
                let (a, b) = tokio::join!(
                    async {
                        let _g = InflightGuard::acquire(&state, "script-1").expect("A wins the race");
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        let run = run_script_trigger(&script, None).await.expect("run A");
                        assert!(run.success);
                        drop(_g);
                        "A-ran".to_string()
                    },
                    async {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        match InflightGuard::acquire(&state, "script-1") {
                            Some(_g) => {
                                drop(_g);
                                run_script_trigger(&script, None).await.expect("run B");
                                "B-ran".to_string()
                            }
                            None => {
                                // 与 refresh_one_inner 的 in-flight 跳过语义一致
                                "B-skipped".to_string()
                            }
                        }
                    },
                );
                assert_eq!(a, "A-ran");
                assert_eq!(b, "B-skipped", "concurrent refresh must be skipped");
            });

        let content = std::fs::read_to_string(root.join("counter.txt")).unwrap();
        assert_eq!(
            content.lines().count(),
            1,
            "script must run exactly once, got {content:?}"
        );

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn find_node_locates_top_level_then_nested() {
        let nodes = tree();
        assert_eq!(
            find_node(&nodes, "local-1")
                .and_then(|n| n.get("type").and_then(Value::as_str).map(String::from)),
            Some("local".into())
        );
        assert_eq!(
            find_node(&nodes, "remote-1")
                .and_then(|n| n.get("url").and_then(Value::as_str).map(String::from)),
            Some("https://example.com/hosts".into())
        );
        assert!(find_node(&nodes, "missing").is_none());
    }

    #[test]
    fn stamp_node_writes_both_fields_and_returns_true_only_when_found() {
        let mut nodes = tree();
        let touched = stamp_node(&mut nodes, "remote-2", "2026-05-09 14:00:00", 1_700_000);
        assert!(touched);
        let stamped = find_node(&nodes, "remote-2").unwrap();
        assert_eq!(
            stamped.get("last_refresh").and_then(Value::as_str),
            Some("2026-05-09 14:00:00")
        );
        assert_eq!(
            stamped.get("last_refresh_ms").and_then(Value::as_i64),
            Some(1_700_000)
        );

        // Unrelated nodes must not be touched.
        let untouched = find_node(&nodes, "remote-1").unwrap();
        assert_eq!(
            untouched.get("last_refresh_ms").and_then(Value::as_i64),
            Some(0)
        );

        assert!(!stamp_node(&mut nodes, "missing-id", "ts", 0));
    }

    #[test]
    fn collect_remote_ids_skips_local_folder_and_disabled_nodes() {
        let ids = collect_remote_ids(&tree());
        // remote-off (on: false) must be excluded like local/folder nodes.
        assert_eq!(
            ids,
            vec![
                "remote-1",
                "remote-2",
                "remote-no-interval",
                "remote-bad-scheme",
                "remote-file"
            ]
        );
    }

    #[test]
    fn collect_due_remote_ids_respects_interval_url_scheme_and_first_run() {
        // now = 1_000_000 ms.
        // remote-1: last_ms=0 → first-run due.
        // remote-2: last_ms=1_000, interval=60s → 999 sec elapsed → due.
        // remote-no-interval: interval=0 → skip.
        // remote-bad-scheme: ftp:// → skip.
        // remote-off: on=false → skipped regardless of interval.
        // remote-file: file:// is allowed, last_ms=0 → due.
        let due = collect_due_remote_ids(&tree(), 1_000_000, &mut HashMap::new());
        assert_eq!(due, vec!["remote-1", "remote-2", "remote-file"]);
    }

    #[test]
    fn collect_due_remote_ids_skips_disabled_remote_nodes() {
        // remote-off has a valid interval and last_refresh_ms = 0 (would
        // be due), but the switch is off — it must never be refreshed by
        // the scanner. A node with a missing `on` field (new item, never
        // toggled) is treated as disabled too, matching aggregate.rs.
        let nodes = json!([
            {
                "id": "remote-off",
                "type": "remote",
                "on": false,
                "url": "https://example.com/off",
                "refresh_interval": 10,
                "last_refresh_ms": 0,
            },
            {
                "id": "remote-no-on",
                "type": "remote",
                "url": "https://example.com/no-on",
                "refresh_interval": 10,
                "last_refresh_ms": 0,
            },
        ])
        .as_array()
        .cloned()
        .unwrap();
        assert!(collect_due_remote_ids(&nodes, 1_000_000, &mut HashMap::new()).is_empty());
        assert!(collect_remote_ids(&nodes).is_empty());
    }

    #[test]
    fn collect_due_remote_ids_skips_when_interval_not_yet_elapsed() {
        // Stamp remote-2 at now-30s and ask for due nodes; with a 60s
        // interval it must not be reported.
        let mut nodes = tree();
        let now_ms: i64 = 10_000_000;
        stamp_node(&mut nodes, "remote-2", "ignored", now_ms - 30_000);
        let due = collect_due_remote_ids(&nodes, now_ms, &mut HashMap::new());
        assert!(!due.contains(&"remote-2".into()));
        // remote-1 (last_ms=0) is still due.
        assert!(due.contains(&"remote-1".into()));
    }

    #[test]
    fn is_failure_throttled_semantics() {
        // 节流判定：仅「已重试 + 周期未结束」节流；首败未重试放行；
        // 周期结束放行（由 collect 解锁新周期）。
        let now: i64 = 10_000_000;
        let rec = RefreshFailureRecord {
            first_failed_ms: now - 5_000,
            retried: false,
        };
        assert!(!is_failure_throttled(Some(&rec), now, 60));
        let rec = RefreshFailureRecord {
            first_failed_ms: now - 5_000,
            retried: true,
        };
        assert!(is_failure_throttled(Some(&rec), now, 60));
        assert!(!is_failure_throttled(Some(&rec), now + 60_000, 60));
        assert!(!is_failure_throttled(None, now, 60));
    }

    #[test]
    fn collect_due_retries_once_then_skips_until_interval() {
        // 完整节流节奏（模拟扫描器多轮）：
        // 首败 → 下次扫描重试一次 → 重试失败 → 周期内跳过 →
        // interval 到期解锁 → 新周期重新开始。
        let mut nodes = tree(); // remote-1: last_ms=0, interval=60s, on=true
        let now_ms: i64 = 1_000_000;
        let mut failures: HashMap<String, RefreshFailureRecord> = HashMap::new();

        // 1. 首次扫描：无失败记录 → due（模拟刷新后失败）
        let due = collect_due_remote_ids(&nodes, now_ms, &mut failures);
        assert!(due.contains(&"remote-1".into()));

        // 2. wrapper 落账「首败」
        failures.insert(
            "remote-1".into(),
            RefreshFailureRecord {
                first_failed_ms: now_ms,
                retried: false,
            },
        );

        // 3. 下一扫描（5s 后）：未重试 → 放行（这是唯一一次重试）
        let due = collect_due_remote_ids(&nodes, now_ms + 5_000, &mut failures);
        assert!(due.contains(&"remote-1".into()));

        // 4. 重试也失败 → 标记已重试
        failures.get_mut("remote-1").unwrap().retried = true;

        // 5. 周期内（interval=60s 未满）：不再触发
        let due = collect_due_remote_ids(&nodes, now_ms + 30_000, &mut failures);
        assert!(
            !due.contains(&"remote-1".into()),
            "retried failure must be skipped inside the cycle"
        );
        let due = collect_due_remote_ids(&nodes, now_ms + 59_000, &mut failures);
        assert!(!due.contains(&"remote-1".into()));

        // 6. interval 到期：解锁并清除记录，恢复正常到期
        let due = collect_due_remote_ids(&nodes, now_ms + 61_000, &mut failures);
        assert!(
            due.contains(&"remote-1".into()),
            "after the cycle the node must be due again"
        );
        assert!(
            failures.get("remote-1").is_none(),
            "unlock must drop the record so the new cycle starts fresh"
        );
    }

    #[test]
    fn next_due_wait_ignores_throttled_node() {
        // 节流中的节点不占用唤醒节奏（否则扫描器会为它提前醒来）。
        let now: i64 = 10_000_000;
        let nodes: Vec<Value> = json!([
            {
                "id": "r1", "type": "remote", "on": true,
                "url": "https://example.com/a", "refresh_interval": 10,
                "last_refresh_ms": 0, // never refreshed → due now (wait 0)
            },
        ])
        .as_array()
        .cloned()
        .unwrap();

        // 无记录 → 立即唤醒（0ms）
        assert_eq!(next_due_wait_ms(&nodes, now, &HashMap::new()), Some(0));

        // 节流中（已重试、周期内）→ 忽略 → None
        let throttled = HashMap::from([(
            "r1".into(),
            RefreshFailureRecord {
                first_failed_ms: now - 2_000,
                retried: true,
            },
        )]);
        assert_eq!(next_due_wait_ms(&nodes, now, &throttled), None);

        // 首败未重试 → 不节流 → 仍按到期唤醒
        let pending_retry = HashMap::from([(
            "r1".into(),
            RefreshFailureRecord {
                first_failed_ms: now - 2_000,
                retried: false,
            },
        )]);
        assert_eq!(next_due_wait_ms(&nodes, now, &pending_retry), Some(0));
    }

    #[test]
    fn format_timestamp_matches_yyyy_mm_dd_hh_mm_ss_layout() {
        // The exact value depends on the local timezone; only the
        // shape is part of the contract with the renderer's display.
        let s = format_timestamp(1_700_000_000_000);
        let bytes = s.as_bytes();
        assert_eq!(bytes.len(), 19);
        assert_eq!(bytes[4], b'-');
        assert_eq!(bytes[7], b'-');
        assert_eq!(bytes[10], b' ');
        assert_eq!(bytes[13], b':');
        assert_eq!(bytes[16], b':');
        for i in [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18] {
            assert!(
                bytes[i].is_ascii_digit(),
                "char at {i} should be a digit: {s}"
            );
        }
    }

    #[test]
    fn write_save_copy_creates_file_with_parent_dirs() {
        let root = std::env::temp_dir().join(format!(
            "swh-save-copy-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("nested").join("mirror.hosts");
        let path_str = path.to_string_lossy().into_owned();

        write_save_copy(&path_str, "127.0.0.1 example.com\n").expect("write save copy");

        assert_eq!(
            std::fs::read_to_string(&path).expect("read mirror"),
            "127.0.0.1 example.com\n"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn write_save_copy_normalizes_crlf_and_skips_rewrite_when_identical() {
        let root = std::env::temp_dir().join(format!(
            "swh-save-copy-crlf-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("mirror.hosts");
        let path_str = path.to_string_lossy().into_owned();

        // First write stores LF; a later CRLF payload with the same
        // logical content must be treated as identical and not rewrite.
        write_save_copy(&path_str, "line1\r\nline2\r\n").expect("first write");
        let mtime_after_first = std::fs::metadata(&path).expect("stat").modified().unwrap();

        write_save_copy(&path_str, "line1\r\nline2\r\n").expect("second write (noop)");
        let mtime_after_second = std::fs::metadata(&path).expect("stat").modified().unwrap();

        assert_eq!(std::fs::read_to_string(&path).expect("read"), "line1\nline2\n");
        assert_eq!(mtime_after_first, mtime_after_second, "mtime must not change on identical content");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn write_save_copy_overwrites_different_content() {
        let root = std::env::temp_dir().join(format!(
            "swh-save-copy-diff-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("mirror.hosts");
        let path_str = path.to_string_lossy().into_owned();

        write_save_copy(&path_str, "old content\n").expect("first write");
        write_save_copy(&path_str, "new content\n").expect("overwrite");

        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new content\n");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn part_file_staging_preserves_binary_and_cleans_up() {
        let root = std::env::temp_dir().join(format!(
            "swh-save-bytes-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let target = root.join("nested").join("installer.7z.exe");
        let part = part_of(&target);
        let payload: Vec<u8> = (0u8..=255).cycle().take(1024 * 64).collect();

        // 旧目标文件存在时，.part 完成后应原子替换且不残留 .part。
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old").unwrap();

        let mut file = open_part_file(&target).expect("open part");
        let written = std::io::Write::write_all(&mut file, &payload);
        assert!(written.is_ok());
        {
            use std::io::Write;
            file.flush().unwrap();
        }
        drop(file);

        finalize_part_file(&part, &target).expect("finalize");

        assert_eq!(std::fs::read(&target).expect("read target"), payload);
        assert!(!part.exists(), "part file must not remain");
        assert!(
            std::fs::metadata(&target).unwrap().len() == payload.len() as u64,
            "old content must be fully replaced"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn copy_file_download_stages_and_replaces() {
        let root = std::env::temp_dir().join(format!(
            "swh-copy-dl-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let src = root.join("src.bin");
        let dst = root.join("sub").join("dst.bin");
        let payload: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
        std::fs::write(&src, &payload).unwrap();

        copy_file_download(&src, &dst).expect("copy file download");

        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        assert!(!dst.with_file_name("dst.bin.part").exists());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn write_save_copy_reports_failure_on_invalid_path() {
        // A path whose parent is an existing *file* cannot be created.
        let root = std::env::temp_dir().join(format!(
            "swh-save-copy-fail-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let blocker = root.join("blocker");
        std::fs::write(&blocker, "i am a file").expect("write blocker");
        let bad_path = blocker.join("mirror.hosts");
        let bad = bad_path.to_string_lossy().into_owned();

        assert!(write_save_copy(&bad, "content").is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn next_due_wait_ms_tracks_earliest_due_event() {
        let now: i64 = 10_000_000;
        // r1: 10s interval, refreshed 5s ago → due in 5s.
        // r2: 60s interval, refreshed 40s ago → due in 20s.
        // r3: 10s interval, never refreshed → due now.
        let nodes = json!([
            {
                "id": "r1", "type": "remote", "on": true, "url": "https://example.com/a",
                "refresh_interval": 10, "last_refresh_ms": now - 5_000,
            },
            {
                "id": "r2", "type": "remote", "on": true, "url": "https://example.com/b",
                "refresh_interval": 60, "last_refresh_ms": now - 40_000,
            },
            {
                "id": "r3", "type": "remote", "on": true, "url": "https://example.com/c",
                "refresh_interval": 10, "last_refresh_ms": 0,
            },
        ])
        .as_array()
        .cloned()
        .unwrap();
        assert_eq!(next_due_wait_ms(&nodes, now, &HashMap::new()), Some(0));

        // Drop the "due now" node: the earliest remaining is r1 at 5s.
        let nodes = json!([
            {
                "id": "r1", "type": "remote", "on": true, "url": "https://example.com/a",
                "refresh_interval": 10, "last_refresh_ms": now - 5_000,
            },
            {
                "id": "r2", "type": "remote", "on": true, "url": "https://example.com/b",
                "refresh_interval": 60, "last_refresh_ms": now - 40_000,
            },
        ])
        .as_array()
        .cloned()
        .unwrap();
        assert_eq!(next_due_wait_ms(&nodes, now, &HashMap::new()), Some(5_000));
    }

    #[test]
    fn next_due_wait_ms_skips_disabled_and_unusable_nodes() {
        let now: i64 = 10_000_000;
        let nodes = json!([
            // interval 0 → never auto-refresh.
            {
                "id": "off", "type": "remote", "on": true, "url": "https://example.com/off",
                "refresh_interval": 0, "last_refresh_ms": now - 100_000,
            },
            // switch off → excluded from the wake computation entirely.
            {
                "id": "switched-off", "type": "remote", "on": false, "url": "https://example.com/x",
                "refresh_interval": 10, "last_refresh_ms": now - 100_000,
            },
            // no id-less / non-remote nodes are walked at all.
            {
                "id": "local", "type": "local", "url": "https://example.com/x",
                "refresh_interval": 10, "last_refresh_ms": now - 100_000,
            },
            // bad scheme is not refreshable by the scanner.
            {
                "id": "ftp", "type": "remote", "on": true, "url": "ftp://example.com/x",
                "refresh_interval": 10, "last_refresh_ms": now - 100_000,
            },
        ])
        .as_array()
        .cloned()
        .unwrap();
        assert_eq!(next_due_wait_ms(&nodes, now, &HashMap::new()), None);
        assert_eq!(next_due_wait_ms(&[], now, &HashMap::new()), None);
    }

    #[test]
    fn scan_delay_from_wait_clamps_to_floor_and_cap() {
        assert_eq!(scan_delay_from_wait(None), SCAN_INTERVAL);
        assert_eq!(scan_delay_from_wait(Some(0)), SCAN_MIN_WAKE);
        assert_eq!(scan_delay_from_wait(Some(-5_000)), SCAN_MIN_WAKE);
        assert_eq!(scan_delay_from_wait(Some(5_000)), SCAN_MIN_WAKE);
        assert_eq!(scan_delay_from_wait(Some(30_000)), Duration::from_secs(30));
        assert_eq!(scan_delay_from_wait(Some(120_000)), SCAN_INTERVAL);
    }

    #[test]
    fn format_script_run_output_carries_header_and_streams() {
        let run = ScriptRun {
            success: true,
            exit_code: 0,
            stdout: "智能模式已开启\n".to_string(),
            stderr: String::new(),
            duration_ms: 1234,
        };
        let out = format_script_run_output(
            "file:///C:/Users/x/智能模式Scoop(3).ps1",
            &run,
        );
        assert!(out.contains("# ==== Script trigger run ===="));
        assert!(out.contains("file:///C:/Users/x/智能模式Scoop(3).ps1"));
        assert!(out.contains("# Status: success (exit code 0)"));
        assert!(out.contains("# Elapsed: 1.23s"));
        assert!(out.contains("--- stdout ---"));
        assert!(out.contains("智能模式已开启"));
        assert!(!out.contains("--- stderr ---"));
    }

    #[test]
    fn format_script_run_output_marks_failure_and_stderr() {
        let run = ScriptRun {
            success: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: "boom\n".to_string(),
            duration_ms: 50,
        };
        let out = format_script_run_output("file:///C:/x/fail.ps1", &run);
        assert!(out.contains("# Status: failed (exit code 1)"));
        assert!(out.contains("--- stderr ---"));
        assert!(out.contains("boom"));
        assert!(!out.contains("--- stdout ---"));
    }

    #[test]
    fn truncate_output_caps_oversized_streams() {
        let big = vec![b'a'; SCRIPT_OUTPUT_CAP + 100];
        let out = truncate_output(&big);
        assert!(out.len() <= SCRIPT_OUTPUT_CAP + 64);
        assert!(out.ends_with("[output truncated]"));
        assert_eq!(truncate_output(b"small"), "small");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn run_script_trigger_executes_real_ps1() {
        use crate::script_trigger::script_path_from_url;
        // 端到端验证：真实 powershell.exe 经 UTF-8 包装执行 GBK 编码脚本，
        // 确认中文输出不再乱码、退出码保留、relative 产物文件落在脚本目录。
        let root = std::env::temp_dir().join(format!(
            "swh-script-run-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("hello.ps1");
        // 脚本按 GBK 字节写入（模拟中文 Windows 上的真实 .ps1）：
        //   Write-Output '智能模式已开启'; Set-Content -LiteralPath '产物.txt' -Value 'done' -Encoding UTF8; exit 0
        let mut gbk: Vec<u8> = b"Write-Output '".to_vec();
        gbk.extend_from_slice(&[0xD6, 0xC7, 0xC4, 0xDC, 0xC4, 0xA3, 0xCA, 0xBD, 0xD2, 0xD1, 0xBF, 0xAA, 0xC6, 0xF4]); // 智能模式已开启
        gbk.extend_from_slice(b"'; Set-Content -LiteralPath '");
        gbk.extend_from_slice(&[0xB2, 0xFA, 0xCE, 0xEF]); // 产物
        gbk.extend_from_slice(b".txt' -Value 'done' -Encoding UTF8; exit 0");
        std::fs::write(&script, &gbk).unwrap();

        let path = script_path_from_url(&format!("file:///{}", script.to_string_lossy()))
            .expect("script url");
        let run = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), run_script_trigger(&path, None))
                    .await
                    .expect("run must not hang")
            })
            .expect("run ok");
        assert!(run.success, "exit code {}", run.exit_code);
        // 中文输出必须正确解码（UTF-8 包装 + 解码链路）
        assert!(
            run.stdout.contains("智能模式已开启"),
            "stdout must decode Chinese correctly, got: {}",
            run.stdout
        );
        // 默认工作目录 = 脚本目录 → 产物文件落在脚本旁
        assert!(
            root.join("产物.txt").exists(),
            "artifact must land next to the script by default"
        );

        // 指定输出目录 → 产物落在那里
        let out_dir = root.join("out");
        let run2 = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), run_script_trigger(&path, Some(&out_dir)))
                    .await
                    .expect("run must not hang")
            })
            .expect("run2 ok");
        assert!(run2.success);
        assert!(
            out_dir.join("产物.txt").exists(),
            "artifact must land in the configured work dir"
        );

        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn run_script_trigger_reports_missing_script() {
        let missing = Path::new("Z:\\definitely\\missing\\nope.ps1");
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_script_trigger(missing, None));
        match result {
            Err(err) => assert!(err.contains("script not found"), "{err}"),
            Ok(_) => panic!("missing script must error"),
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn run_script_trigger_executes_real_bat() {
        // 端到端验证：.bat 走 cmd.exe 分支，退出码/输出/产物目录都正确。
        let root = std::env::temp_dir().join(format!(
            "swh-bat-run-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // 注意批处理需要 CRLF 行尾；路径含空格验证引号处理
        let script = root.join("my script.bat");
        std::fs::write(
            &script,
            "@echo off\r\necho bat-trigger-ok\r\necho done>rel_out.txt\r\nexit /b 0\r\n",
        )
        .unwrap();

        let run = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), run_script_trigger(&script, None))
                    .await
                    .expect("run must not hang")
            })
            .expect("run ok");
        assert!(run.success, "exit code {}", run.exit_code);
        assert!(
            run.stdout.contains("bat-trigger-ok"),
            "stdout: {}",
            run.stdout
        );
        // 默认工作目录 = 批处理所在目录
        assert!(root.join("rel_out.txt").exists(), "artifact next to bat");

        // 退出码 3 应透传
        let fail_script = root.join("fail.bat");
        std::fs::write(&fail_script, "@echo off\r\nexit /b 3\r\n").unwrap();
        let run2 = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), run_script_trigger(&fail_script, None))
                    .await
                    .expect("run must not hang")
            })
            .expect("run2 ok");
        assert!(!run2.success, "exit 3 must be a failure");
        assert_eq!(run2.exit_code, 3);

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn is_batch_script_detects_bat_and_cmd_only() {
        assert!(is_batch_script(Path::new(r"C:\x\a.bat")));
        assert!(is_batch_script(Path::new(r"C:\x\a.cmd")));
        assert!(is_batch_script(Path::new(r"C:\x\a.BAT")));
        assert!(!is_batch_script(Path::new(r"C:\x\a.ps1")));
        assert!(!is_batch_script(Path::new(r"C:\x\a.txt")));
        assert!(!is_batch_script(Path::new(r"C:\x\a.bat.exe")));
    }

    #[test]
    fn decode_script_bytes_passes_utf8_through() {
        assert_eq!(
            decode_script_bytes("智能模式已开启".as_bytes()),
            "智能模式已开启"
        );
        assert_eq!(decode_script_bytes(b"plain ascii"), "plain ascii");
    }

    #[test]
    fn decode_script_bytes_falls_back_to_gbk() {
        // 智能模式已开启 的 GBK(CP936) 编码
        let gbk = [
            0xD6, 0xC7, 0xC4, 0xDC, 0xC4, 0xA3, 0xCA, 0xBD, 0xD2, 0xD1, 0xBF, 0xAA, 0xC6, 0xF4,
        ];
        assert_eq!(decode_script_bytes(&gbk), "智能模式已开启");
    }

    #[test]
    fn resolve_script_work_dir_prefers_explicit_dir_and_creates_it() {
        let root = std::env::temp_dir().join(format!(
            "swh-workdir-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let script_dir = root.join("script");
        std::fs::create_dir_all(&script_dir).unwrap();
        let script = script_dir.join("run.ps1");

        // 未指定 → 脚本所在目录
        assert_eq!(resolve_script_work_dir(&script, None), script_dir);
        // 指定目录 → 使用并自动创建
        let out = root.join("out");
        assert_eq!(resolve_script_work_dir(&script, Some(&out)), out);
        assert!(out.exists(), "explicit work dir must be created");
        // 指定路径是文件 → 退回脚本目录
        let blocker = root.join("blocker");
        std::fs::write(&blocker, "i am a file").unwrap();
        assert_eq!(resolve_script_work_dir(&script, Some(&blocker)), script_dir);

        std::fs::remove_dir_all(root).ok();
    }
}
