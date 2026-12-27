mod download_done;
mod mysql_db;
pub mod telnet;
pub mod upk;
mod vod_upgrade;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

#[derive(Clone, Serialize)]
struct PushProgress {
    host: String,
    stage: String,
    sent: u64,
    total: u64,
    percent: f64,
}

#[derive(Debug, Clone, Serialize)]
struct Fg63Ack {
    from: String,
    message: String,
    /// 本 socket 收到的回包序号（从 1 开始）
    stage: u8,
}

#[derive(Clone, Serialize)]
struct Fg63AckEvent {
    host: String,
    ack: Fg63Ack,
}

#[derive(Clone, Serialize)]
struct TriggerResult {
    sent: usize,
    xml: String,
    acks: Vec<Fg63Ack>,
    listened: bool,
    listen_error: Option<String>,
}

/// 新版远程升级服务（2026-09-16 起）在下载完成后：
/// 1. 创建设备上的 `/evideoktv/bin/remoteupdate/temp/download.done`；
/// 2. 把第二次 FG63 发往固定地址 `127.0.0.1`，工具所在 PC 收不到。
///
/// 因此工具只从第一次 FG63（errorcode=6，“已接收”）确认 FG62 已被设备收到；
/// 下载完成改由前端轮询 HTTP 9166 的 `download.done` 是否存在来判定。
/// 保留通用收集函数最多接收两条的能力，供有其他回包来源时使用。
const REQUIRED_FG63_ACKS: usize = 1;
const DEFAULT_FG63_WAIT_MS: u64 = 60_000;

/// 在同一个 UDP socket 上收集 FG63，每读到一条就立即通过 `on_ack` 通知调用方，
/// 直到收到 `max_acks` 条或达到总等待时间。
///
/// 每收到一条都会立即调用 `on_ack`，前端无需等完整的 ackWait 就能显示已到达的回包。
fn collect_fg63_acks<F>(
    sock: &UdpSocket,
    wait_ms: u64,
    max_acks: usize,
    mut on_ack: F,
) -> Vec<Fg63Ack>
where
    F: FnMut(&Fg63Ack),
{
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut acks = Vec::new();
    let mut buf = [0u8; 65535];

    while acks.len() < max_acks {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        sock.set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok();
        match sock.recv_from(&mut buf) {
            Ok((len, peer)) => {
                if len > 0 {
                    let stage = (acks.len() + 1) as u8;
                    let ack = Fg63Ack {
                        from: peer.to_string(),
                        message: String::from_utf8_lossy(&buf[..len]).to_string(),
                        stage,
                    };
                    on_ack(&ack);
                    acks.push(ack);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => {
                // 偶发 ICMP/网络错误不应把已经收到的第一条回包一起丢掉；
                // 稍作退避后继续等到总超时。
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    acks
}

#[derive(Debug, Clone, Deserialize)]
struct TriggerTarget {
    host: String,
    #[serde(default)]
    name: String,
    remote: String,
}

#[derive(Debug, Clone, Serialize)]
struct TriggerTargetResult {
    host: String,
    name: String,
    sent: bool,
    xml: String,
    acks: Vec<Fg63Ack>,
    listen_error: Option<String>,
    error: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    #[serde(rename = "mainServerIP")]
    main_server_ip: String,
    #[serde(rename = "packageFileSaveDirectory")]
    package_file_save_directory: String,
    #[serde(rename = "autoUpdate")]
    auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            main_server_ip: String::new(),
            package_file_save_directory: String::new(),
            auto_update: true,
        }
    }
}

fn program_dir() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return Ok(dir.to_path_buf());
        }
    }
    std::env::current_dir().map_err(|e| format!("获取程序运行目录失败: {e}"))
}

fn default_download_dir(dir: &Path) -> String {
    dir.join("downloads").to_string_lossy().to_string()
}

fn is_valid_ipv4(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|part| {
        !part.is_empty()
            && part.len() <= 3
            && part.chars().all(|c| c.is_ascii_digit())
            && !(part.len() > 1 && part.starts_with('0'))
            && part.parse::<u8>().is_ok()
    })
}

fn read_settings() -> Result<Settings, String> {
    let dir = program_dir()?;
    let path = dir.join("config.json");
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("读取配置文件 {} 失败: {e}", path.display())),
    };

    let mut settings = if raw.trim().is_empty() {
        Settings::default()
    } else {
        serde_json::from_str::<Settings>(&raw)
            .map_err(|e| format!("解析配置文件 {} 失败: {e}", path.display()))?
    };

    settings.main_server_ip = settings.main_server_ip.trim().to_string();
    settings.package_file_save_directory = settings.package_file_save_directory.trim().to_string();
    if settings.package_file_save_directory.is_empty() {
        settings.package_file_save_directory = default_download_dir(&dir);
    }
    Ok(settings)
}

fn write_settings(mut settings: Settings) -> Result<Settings, String> {
    let dir = program_dir()?;
    settings.main_server_ip = settings.main_server_ip.trim().to_string();
    if !is_valid_ipv4(&settings.main_server_ip) {
        return Err("锋云主服IP格式不合法".to_string());
    }

    settings.package_file_save_directory = settings.package_file_save_directory.trim().to_string();
    if settings.package_file_save_directory.is_empty() {
        settings.package_file_save_directory = default_download_dir(&dir);
    }

    let path = dir.join("config.json");
    let json =
        serde_json::to_string_pretty(&settings).map_err(|e| format!("序列化配置失败: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("写入配置文件 {} 失败: {e}", path.display()))?;
    Ok(settings)
}

struct DownloadControl {
    cancel: Arc<AtomicBool>,
    pause_tx: watch::Sender<bool>,
}

#[derive(Default)]
struct DownloadManager {
    tasks: Mutex<HashMap<String, DownloadControl>>,
}

impl DownloadManager {
    fn register(&self, id: &str) -> Result<DownloadControl, String> {
        let mut tasks = self
            .tasks
            .lock()
            .map_err(|_| "下载任务锁失败".to_string())?;
        if tasks.contains_key(id) {
            return Err("该下载任务已存在".to_string());
        }
        let (pause_tx, _) = watch::channel(false);
        let control = DownloadControl {
            cancel: Arc::new(AtomicBool::new(false)),
            pause_tx,
        };
        tasks.insert(
            id.to_string(),
            DownloadControl {
                cancel: control.cancel.clone(),
                pause_tx: control.pause_tx.clone(),
            },
        );
        Ok(control)
    }

    fn set_paused(&self, id: &str, paused: bool) -> Result<(), String> {
        let tasks = self
            .tasks
            .lock()
            .map_err(|_| "下载任务锁失败".to_string())?;
        let task = tasks.get(id).ok_or_else(|| "下载任务不存在".to_string())?;
        task.pause_tx
            .send(paused)
            .map_err(|_| "下载任务已结束".to_string())
    }

    fn cancel(&self, id: &str) -> Result<(), String> {
        let tasks = self
            .tasks
            .lock()
            .map_err(|_| "下载任务锁失败".to_string())?;
        let task = tasks.get(id).ok_or_else(|| "下载任务不存在".to_string())?;
        task.cancel.store(true, Ordering::SeqCst);
        let _ = task.pause_tx.send(false);
        Ok(())
    }

    fn finish(&self, id: &str) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.remove(id);
        }
    }
}

#[derive(Clone, Serialize)]
struct DownloadProgress {
    id: String,
    status: String,
    downloaded: u64,
    total: u64,
    percent: f64,
    file_path: String,
    error: Option<String>,
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "download.bin".to_string()
    } else {
        cleaned
    }
}

fn file_name_from_url(url: &str) -> Option<String> {
    let without_query = url.split('?').next().unwrap_or(url);
    without_query
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(|name| sanitize_file_name(name))
}

fn unique_download_path(dir: &Path, file_name: &str) -> PathBuf {
    let path = dir.join(file_name);
    if !path.exists() {
        return path;
    }
    let path_obj = Path::new(file_name);
    let stem = path_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path_obj.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..=9999 {
        let name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", std::process::id()))
}

fn temp_download_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(".temp");
    PathBuf::from(name)
}

async fn run_download(
    app: AppHandle,
    id: String,
    url: String,
    file_name: Option<String>,
    output_dir: String,
    cancel: Arc<AtomicBool>,
    mut pause_rx: watch::Receiver<bool>,
) {
    let emit = |status: &str,
                downloaded: u64,
                total: u64,
                percent: f64,
                file_path: String,
                error: Option<String>| {
        let _ = app.emit(
            "download-progress",
            DownloadProgress {
                id: id.clone(),
                status: status.to_string(),
                downloaded,
                total,
                percent,
                file_path,
                error,
            },
        );
    };

    let result: Result<(u64, String), String> = async {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| format!("创建HTTP客户端失败: {e}"))?;
        let response = client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("请求下载地址失败: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("下载服务器返回 HTTP {}", response.status()));
        }
        let total = response.content_length().unwrap_or(0);
        let name = file_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| file_name_from_url(&url))
            .unwrap_or_else(|| "download.bin".to_string());
        let dir = PathBuf::from(&output_dir);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| format!("创建下载目录失败: {e}"))?;
        let target = unique_download_path(&dir, &sanitize_file_name(&name));
        let temp_target = temp_download_path(&target);
        let mut file = tokio::fs::File::create(&temp_target)
            .await
            .map_err(|e| format!("创建下载文件失败: {e}"))?;
        let mut stream = response.bytes_stream();
        let mut downloaded = 0u64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        emit(
            "downloading",
            0,
            total,
            0.0,
            target.display().to_string(),
            None,
        );
        while let Some(item) = stream.next().await {
            if cancel.load(Ordering::SeqCst) {
                file.flush().await.ok();
                drop(file);
                let _ = tokio::fs::remove_file(&temp_target).await;
                return Err("__CANCELLED__".to_string());
            }
            while *pause_rx.borrow() {
                if cancel.load(Ordering::SeqCst) {
                    file.flush().await.ok();
                    drop(file);
                    let _ = tokio::fs::remove_file(&temp_target).await;
                    return Err("__CANCELLED__".to_string());
                }
                if pause_rx.changed().await.is_err() {
                    break;
                }
            }
            let chunk = item.map_err(|e| format!("下载数据失败: {e}"))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("写入下载文件失败: {e}"))?;
            downloaded += chunk.len() as u64;
            let pct = if total > 0 {
                (downloaded as f64 * 100.0 / total as f64).min(100.0)
            } else {
                0.0
            };
            if last_emit.elapsed() >= Duration::from_millis(150) {
                emit(
                    "downloading",
                    downloaded,
                    total,
                    pct,
                    target.display().to_string(),
                    None,
                );
                last_emit = Instant::now();
            }
        }
        file.flush()
            .await
            .map_err(|e| format!("刷新下载文件失败: {e}"))?;
        file.sync_all()
            .await
            .map_err(|e| format!("同步下载文件失败: {e}"))?;
        drop(file);
        tokio::fs::rename(&temp_target, &target)
            .await
            .map_err(|e| format!("重命名下载文件失败: {e}"))?;
        emit(
            "completed",
            downloaded,
            total,
            100.0,
            target.display().to_string(),
            None,
        );
        Ok((downloaded, target.display().to_string()))
    }
    .await;

    match result {
        Ok(_) => {}
        Err(e) if e == "__CANCELLED__" => {
            emit("cancelled", 0, 0, 0.0, String::new(), None);
        }
        Err(e) => {
            emit("error", 0, 0, 0.0, String::new(), Some(e));
        }
    }
}

#[tauri::command]
async fn start_download(
    app: AppHandle,
    manager: State<'_, Arc<DownloadManager>>,
    id: String,
    url: String,
    file_name: Option<String>,
) -> Result<String, String> {
    let settings = read_settings()?;
    if id.trim().is_empty() {
        return Err("下载任务ID不能为空".to_string());
    }
    let control = manager.register(&id)?;
    let manager_clone = manager.inner().clone();
    let task_id = id.clone();
    let app_handle = app.clone();
    let cancel = control.cancel;
    let pause_rx = control.pause_tx.subscribe();
    tauri::async_runtime::spawn(async move {
        run_download(
            app_handle,
            task_id.clone(),
            url,
            file_name,
            settings.package_file_save_directory,
            cancel,
            pause_rx,
        )
        .await;
        manager_clone.finish(&task_id);
    });
    Ok(id)
}

#[tauri::command]
fn pause_download(manager: State<'_, Arc<DownloadManager>>, id: String) -> Result<(), String> {
    manager.set_paused(&id, true)
}

#[tauri::command]
fn resume_download(manager: State<'_, Arc<DownloadManager>>, id: String) -> Result<(), String> {
    manager.set_paused(&id, false)
}

#[tauri::command]
fn cancel_download(manager: State<'_, Arc<DownloadManager>>, id: String) -> Result<(), String> {
    manager.cancel(&id)
}

#[tauri::command]
fn load_settings() -> Result<Settings, String> {
    read_settings()
}

#[tauri::command]
fn save_settings(settings: Settings) -> Result<Settings, String> {
    write_settings(settings)
}

#[tauri::command]
fn file_exists(path: String) -> bool {
    Path::new(&path).is_file()
}

/// 删除本地指定文件；路径必须是文件而不是目录。删除成功返回 `true`，
/// 文件不存在、路径为目录或删除失败返回 `false`。
#[tauri::command]
fn delete_local_file(path: String) -> bool {
    let path = Path::new(&path);
    if !path.is_file() {
        return false;
    }
    fs::remove_file(path).is_ok()
}

#[tauri::command]
async fn mysql_select(
    config: mysql_db::MysqlConfig,
    sql: String,
    params: Option<Vec<serde_json::Value>>,
) -> Result<mysql_db::MysqlQueryResult, String> {
    tauri::async_runtime::spawn_blocking(move || mysql_db::select(&config, &sql, params))
        .await
        .map_err(|e| format!("MySQL 查询任务失败: {e}"))?
}

#[tauri::command]
async fn push_package(
    app: AppHandle,
    host: String,
    port: u16,
    file: String,
    remote: String,
    chunk: Option<usize>,
    delay_ms: Option<u64>,
    reply_timeout_ms: Option<u64>,
) -> Result<String, String> {
    let chunk = chunk.unwrap_or(65536).max(1024);
    let delay = delay_ms.unwrap_or(10);
    let reply_timeout = reply_timeout_ms.unwrap_or(vod_upgrade::DEFAULT_PUSH_REPLY_TIMEOUT_MS);
    tauri::async_runtime::spawn_blocking(move || {
        let app_handle = app.clone();
        let host_for_event = host.clone();
        let mut last_pct = -1.0_f64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let reply = vod_upgrade::tcp_push(
            &host,
            port,
            Path::new(&file),
            &remote,
            chunk,
            delay,
            reply_timeout,
            |sent, total| {
                let pct = if total > 0 {
                    sent as f64 * 100.0 / total as f64
                } else {
                    100.0
                };
                if last_pct < 0.0
                    || pct - last_pct >= 1.0
                    || sent == total
                    || last_emit.elapsed() >= Duration::from_millis(200)
                {
                    last_pct = pct;
                    last_emit = Instant::now();
                    let _ = app_handle.emit(
                        "push-progress",
                        PushProgress {
                            host: host_for_event.clone(),
                            stage: "push".into(),
                            sent,
                            total,
                            percent: (pct * 10.0).round() / 10.0,
                        },
                    );
                }
            },
        )?;
        let _ = app_handle.emit(
            "push-progress",
            PushProgress {
                host: host_for_event.clone(),
                stage: "push".into(),
                sent: 0,
                total: 0,
                percent: 100.0,
            },
        );
        Ok::<String, String>(reply)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

const DEFAULT_DOWNLOAD_DONE_HTTP_PORT: u16 = 9166;
const DEFAULT_DOWNLOAD_DONE_POLL_MS: u64 = 1_000;
const DEFAULT_DOWNLOAD_DONE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Debug, Serialize)]
struct DownloadDoneStatus {
    host: String,
    exists: bool,
    last_modified: Option<String>,
    error: Option<String>,
}

/// 通过 HTTP 9166 检查设备上的 `download.done` 是否存在（HEAD 请求）。
///
/// 返回每台主机的 `exists` 与可选的 `Last-Modified` 响应头；网络失败会在 `error` 中报告，
/// 单台失败不会中断其他主机的检查。
#[tauri::command]
async fn check_download_done(
    hosts: Vec<String>,
    http_port: Option<u16>,
    timeout_ms: Option<u64>,
) -> Result<Vec<DownloadDoneStatus>, String> {
    if hosts.is_empty() {
        return Err("hosts 不能为空".to_string());
    }
    let http_port = http_port.unwrap_or(DEFAULT_DOWNLOAD_DONE_HTTP_PORT);
    let timeout = timeout_ms.unwrap_or(3_000).clamp(200, 60_000);
    let client = download_done::build_client(timeout)?;
    let mut tasks = Vec::with_capacity(hosts.len());
    for host in hosts {
        let client = client.clone();
        let host = host.trim().to_string();
        tasks.push(
            async move { download_done::check_one(&client, &host, http_port, timeout).await },
        );
    }
    Ok(futures_util::future::join_all(tasks).await)
}

/// 轮询多台设备的 `download.done`，直到每台都出现新标记或超时。
///
/// `not_before_ms` 是发送 FG62 前各设备旧 `download.done` 的 Last-Modified 毫秒时间戳
/// （无旧文件为 null）。新文件的 Last-Modified 必须严格晚于该时间，避免上次升级遗留的
/// 旧标记让本次立即误判成功。
#[tauri::command]
async fn wait_download_done(
    hosts: Vec<String>,
    http_port: Option<u16>,
    poll_ms: Option<u64>,
    timeout_ms: Option<u64>,
    not_before_ms: Option<Vec<Option<u64>>>,
) -> Result<Vec<DownloadDoneStatus>, String> {
    if hosts.is_empty() {
        return Err("hosts 不能为空".to_string());
    }
    if let Some(ref baseline) = not_before_ms {
        if baseline.len() != hosts.len() {
            return Err("notBeforeMs 长度必须与 hosts 一致".to_string());
        }
    }
    let http_port = http_port.unwrap_or(DEFAULT_DOWNLOAD_DONE_HTTP_PORT);
    let poll = poll_ms.unwrap_or(DEFAULT_DOWNLOAD_DONE_POLL_MS).max(100);
    let timeout = timeout_ms
        .unwrap_or(DEFAULT_DOWNLOAD_DONE_TIMEOUT_MS)
        .max(100);
    let client = download_done::build_client(3_000)?;
    let results = download_done::wait_for_done(
        &client,
        &hosts,
        http_port,
        poll,
        timeout,
        not_before_ms.as_deref(),
    )
    .await;
    Ok(results)
}

#[derive(Debug, Clone, Deserialize)]
struct PushTarget {
    host: String,
    port: u16,
    remote: String,
}

#[derive(Debug, Clone, Serialize)]
struct PushTargetResult {
    host: String,
    ok: bool,
    reply: String,
}

/// 同时向多台服务器推送同一个升级包。
///
/// 每个目标运行在独立线程中，互不阻塞；调用方通过 `push-progress` 事件中的
/// `host` 字段区分各服务器进度。所有任务结束后才返回结果列表。
#[tauri::command]
async fn push_packages_concurrent(
    app: AppHandle,
    targets: Vec<PushTarget>,
    file: String,
    chunk: Option<usize>,
    delay_ms: Option<u64>,
    reply_timeout_ms: Option<u64>,
) -> Result<Vec<PushTargetResult>, String> {
    let chunk = chunk.unwrap_or(65536).max(1024);
    let delay = delay_ms.unwrap_or(10);
    let reply_timeout = reply_timeout_ms.unwrap_or(vod_upgrade::DEFAULT_PUSH_REPLY_TIMEOUT_MS);

    let handles = targets
        .into_iter()
        .map(|target| {
            let app_handle = app.clone();
            let file = file.clone();
            std::thread::spawn(move || {
                let host = target.host.clone();
                let result = vod_upgrade::tcp_push(
                    &target.host,
                    target.port,
                    Path::new(&file),
                    &target.remote,
                    chunk,
                    delay,
                    reply_timeout,
                    |sent, total| {
                        let percent = if total > 0 {
                            sent as f64 * 100.0 / total as f64
                        } else {
                            100.0
                        };
                        let _ = app_handle.emit(
                            "push-progress",
                            PushProgress {
                                host: host.clone(),
                                stage: "push".into(),
                                sent,
                                total,
                                percent: (percent * 10.0).round() / 10.0,
                            },
                        );
                    },
                );
                match result {
                    Ok(reply) => PushTargetResult {
                        host: target.host,
                        ok: reply.to_lowercase().contains("right"),
                        reply,
                    },
                    Err(e) => PushTargetResult {
                        host: target.host,
                        ok: false,
                        reply: e,
                    },
                }
            })
        })
        .collect::<Vec<_>>();

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        let result = handle.join().map_err(|_| "推送线程异常退出".to_string())?;
        results.push(result);
    }
    Ok(results)
}

#[tauri::command]
async fn test_tcp_connection(
    host: String,
    port: Option<u16>,
    timeout_ms: Option<u64>,
) -> Result<(), String> {
    let port = port.unwrap_or(8098);
    let timeout_ms = timeout_ms.unwrap_or(3000);
    tauri::async_runtime::spawn_blocking(move || {
        vod_upgrade::tcp_connect_test(&host, port, timeout_ms)
    })
    .await
    .map_err(|e| format!("连接测试任务失败: {e}"))?
}

#[tauri::command]
async fn trigger_upgrade(
    app: AppHandle,
    host: String,
    port: u16,
    file: String,
    remote: String,
    taskid: String,
    version: String,
    returnport: Option<u16>,
    ack_wait_ms: Option<u64>,
    auto_update: Option<bool>,
    wait_for_second_ack: Option<bool>,
) -> Result<TriggerResult, String> {
    let returnport = returnport.unwrap_or(9936);
    let wait_ms = ack_wait_ms.unwrap_or(DEFAULT_FG63_WAIT_MS);
    let auto_update = auto_update.unwrap_or(true);
    let required_acks = if wait_for_second_ack.unwrap_or(false) {
        REQUIRED_FG63_ACKS
    } else {
        1
    };
    tauri::async_runtime::spawn_blocking(move || {
        let p = Path::new(&file);
        let (md5_hex, size) =
            vod_upgrade::md5_hex_file(p).map_err(|e| format!("计算 MD5 失败: {e}"))?;
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("package")
            .to_string();
        let remote_path = if remote.starts_with('/') {
            remote.clone()
        } else {
            format!("/{remote}")
        };
        let url = format!("http://{host}:9166{remote_path}");
        let mut acks: Vec<Fg63Ack> = Vec::new();
        let listened = true;

        // 先绑定回包端口，再把真实生效的端口写入 FG62 的 returnport。
        // 请求的端口不可用时改用临时端口，而不是继续声明一个收不到回包的端口。
        let (sock, actual_returnport, listen_error) = match UdpSocket::bind(("0.0.0.0", returnport))
        {
            Ok(sock) => (sock, returnport, None),
            Err(e) => {
                let sock = UdpSocket::bind(("0.0.0.0", 0))
                    .map_err(|e2| format!("绑定临时 UDP 端口失败: {e2}"))?;
                let actual = sock
                    .local_addr()
                    .map_err(|e2| format!("读取临时 UDP 端口失败: {e2}"))?
                    .port();
                (
                    sock,
                    actual,
                    Some(format!(
                        "绑定回包端口 {returnport} 失败，已改用 {actual}: {e}"
                    )),
                )
            }
        };

        // 服务端实际按 UDP 源地址 + returnport 回包；这里同时写入真实的 fromip/toip。
        let (fromip, toip) = vod_upgrade::ipv4_endpoints(&host, port)
            .map_err(|e| format!("解析本机/服务器地址失败: {e}"))?;
        let xml = vod_upgrade::fg62_xml(
            &fromip,
            &toip,
            &taskid,
            auto_update,
            actual_returnport,
            "1",
            "91",
            &[vod_upgrade::Fg62File {
                fileid: taskid.clone(),
                name,
                url,
                filesize: size,
                md5: md5_hex,
                updateversion: version,
            }],
        );

        // 真实发送方是 "KM" + LE32(len) + 0x01 0x00 + XML 的 UDP 帧; 裸 XML 会触发
        // 远程升级服务 "ResolveUdpPackage 失败, message错误"
        let frame = vod_upgrade::frame_km(&xml);
        let sent = sock
            .send_to(&frame, (toip.as_str(), port))
            .map_err(|e| format!("发送 FG62 失败: {e}"))?;

        // 收到设备的“已接收”FG63 即认为触发成功；下载完成改由 download.done 轮询判断。
        acks.extend(collect_fg63_acks(&sock, wait_ms, required_acks, |ack| {
            let _ = app.emit(
                "fg63-ack",
                Fg63AckEvent {
                    host: host.clone(),
                    ack: ack.clone(),
                },
            );
        }));

        let _ = app.emit(
            "push-progress",
            PushProgress {
                host,
                stage: "trigger".into(),
                sent: 0,
                total: 0,
                percent: 100.0,
            },
        );

        Ok::<TriggerResult, String>(TriggerResult {
            sent,
            xml,
            acks,
            listened,
            listen_error,
        })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
async fn trigger_upgrades_concurrent(
    app: AppHandle,
    targets: Vec<TriggerTarget>,
    port: u16,
    file: String,
    version: String,
    taskid: String,
    returnport: Option<u16>,
    ack_wait_ms: Option<u64>,
    auto_update: Option<bool>,
    wait_for_second_ack: Option<bool>,
) -> Result<Vec<TriggerTargetResult>, String> {
    let returnport = returnport.unwrap_or(9936);
    let wait_ms = ack_wait_ms.unwrap_or(DEFAULT_FG63_WAIT_MS);
    let auto_update = auto_update.unwrap_or(true);
    let required_acks = if wait_for_second_ack.unwrap_or(false) {
        REQUIRED_FG63_ACKS
    } else {
        1
    };

    // 每台服务器使用独立回包端口，避免多台设备的 FG63 回包落到同一个 socket
    // 后无法区分来源。优先使用配置端口 + 序号，冲突时退回临时端口。
    let max_port = returnport
        .saturating_add(targets.len().min(64) as u16)
        .min(65535);
    let mut port_alloc = returnport;
    let mut next_port = || -> Option<u16> {
        if port_alloc == 0 || port_alloc > max_port {
            return None;
        }
        let port = port_alloc;
        port_alloc = port_alloc.checked_add(1).unwrap_or(0);
        Some(port)
    };

    let handles = targets
        .into_iter()
        .map(|target| {
            let app_handle = app.clone();
            let file = file.clone();
            let version = version.clone();
            let taskid = taskid.clone();
            let preferred_port = next_port().unwrap_or(0);
            std::thread::spawn(move || {
                let host = target.host.trim().to_string();
                let fail = |error: String, xml: String| TriggerTargetResult {
                    host: host.clone(),
                    name: target.name.clone(),
                    sent: false,
                    xml,
                    acks: Vec::new(),
                    listen_error: None,
                    error: Some(error),
                };

                let p = Path::new(&file);
                let (md5_hex, size) = match vod_upgrade::md5_hex_file(p) {
                    Ok(v) => v,
                    Err(e) => return fail(format!("计算 MD5 失败: {e}"), String::new()),
                };
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("package")
                    .to_string();
                let remote_path = if target.remote.starts_with('/') {
                    target.remote.clone()
                } else {
                    format!("/{}", target.remote)
                };
                let url = format!("http://{host}:9166{remote_path}");

                let (sock, actual_returnport, listen_error) = if preferred_port > 0 {
                    match UdpSocket::bind(("0.0.0.0", preferred_port)) {
                        Ok(sock) => (sock, preferred_port, None),
                        Err(e) => match UdpSocket::bind(("0.0.0.0", 0)) {
                            Ok(sock) => {
                                let actual = sock
                                    .local_addr()
                                    .map(|a| a.port())
                                    .unwrap_or(preferred_port);
                                (
                                    sock,
                                    actual,
                                    Some(format!(
                                        "绑定回包端口 {preferred_port} 失败，已改用 {actual}: {e}"
                                    )),
                                )
                            }
                            Err(e2) => {
                                return fail(format!("绑定回包端口失败: {e2}"), String::new())
                            }
                        },
                    }
                } else {
                    return fail("可用的回包端口已耗尽".to_string(), String::new());
                };

                let (fromip, toip) = match vod_upgrade::ipv4_endpoints(&host, port) {
                    Ok(v) => v,
                    Err(e) => return fail(format!("解析本机/服务器地址失败: {e}"), String::new()),
                };
                let xml = vod_upgrade::fg62_xml(
                    &fromip,
                    &toip,
                    &taskid,
                    auto_update,
                    actual_returnport,
                    "1",
                    "91",
                    &[vod_upgrade::Fg62File {
                        fileid: taskid.clone(),
                        name,
                        url,
                        filesize: size,
                        md5: md5_hex,
                        updateversion: version.clone(),
                    }],
                );
                let frame = vod_upgrade::frame_km(&xml);
                if let Err(e) = sock.send_to(&frame, (toip.as_str(), port)) {
                    return fail(format!("发送 FG62 失败: {e}"), xml);
                }
                let _ = app_handle.emit(
                    "push-progress",
                    PushProgress {
                        host: host.clone(),
                        stage: "trigger".into(),
                        sent: 0,
                        total: 0,
                        percent: 100.0,
                    },
                );

                // 新版远程升级服务只把“已接收”FG63 发回工具（fromip），
                // 第二次 FG63 固定发往设备本机 127.0.0.1，收不到；这里收一条即可。
                let acks = collect_fg63_acks(&sock, wait_ms, required_acks, |ack| {
                    let _ = app_handle.emit(
                        "fg63-ack",
                        Fg63AckEvent {
                            host: host.clone(),
                            ack: ack.clone(),
                        },
                    );
                });
                TriggerTargetResult {
                    host,
                    name: target.name,
                    sent: true,
                    xml,
                    acks,
                    listen_error,
                    error: None,
                }
            })
        })
        .collect::<Vec<_>>();

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        results.push(handle.join().map_err(|_| "触发线程异常退出".to_string())?);
    }
    Ok(results)
}

/// 解密 `.upk_*.passed` 升级包。
///
/// `key` 使用字符串传递：云端密钥是 64 位整数，超过 JavaScript `number`
/// 的 53 位精度，前端直接传 JSON number 会丢数字。
#[tauri::command]
async fn decrypt_upk(
    input: String,
    output: String,
    key: String,
) -> Result<upk::DecryptReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        upk::decrypt_upk_file(Path::new(&input), Path::new(&output), &key)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 通过设备 telnet 服务登录 shell，逐个删除指定文件。
///
/// 参数由前端调用时传入，不在后端写死账号密码。`paths` 是服务器上的绝对文件路径；
/// 每个文件的删除结果见返回值的 `files`，只要全部 `exit_code == 0` 时 `success`
/// 才为 `true`。连接、登录或超时失败会返回带去除密码后的 telnet 交互记录的错误。
#[tauri::command]
async fn telnet_delete_files(
    host: String,
    port: Option<u16>,
    username: String,
    password: String,
    paths: Vec<String>,
    timeout_ms: Option<u64>,
) -> Result<telnet::TelnetDeleteResult, String> {
    let port = port.unwrap_or(telnet::DEFAULT_TELNET_PORT);
    let timeout_ms = telnet::normalize_timeout_ms(timeout_ms);
    tauri::async_runtime::spawn_blocking(move || {
        telnet::delete_files(&host, port, &username, &password, &paths, timeout_ms)
    })
    .await
    .map_err(|e| format!("telnet 后台任务失败: {e}"))?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(Arc::new(DownloadManager::default()))
        .invoke_handler(tauri::generate_handler![
            push_package,
            push_packages_concurrent,
            check_download_done,
            wait_download_done,
            trigger_upgrade,
            trigger_upgrades_concurrent,
            decrypt_upk,
            telnet_delete_files,
            load_settings,
            save_settings,
            file_exists,
            delete_local_file,
            mysql_select,
            test_tcp_connection,
            start_download,
            pause_download,
            resume_download,
            cancel_download
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ipv4_addresses() {
        assert!(is_valid_ipv4("192.168.10.3"));
        assert!(is_valid_ipv4("10.0.0.1"));
        assert!(!is_valid_ipv4(""));
        assert!(!is_valid_ipv4("999.1.1.1"));
        assert!(!is_valid_ipv4("192.168.1"));
        assert!(!is_valid_ipv4("192.168.1.01"));
        assert!(!is_valid_ipv4("abc.def.1.1"));
    }

    #[test]
    fn collects_both_fg63_acknowledgements() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();

        let sender = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let (_, peer) = server.recv_from(&mut buf).unwrap();
            server.send_to(b"first", peer).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            server.send_to(b"second", peer).unwrap();
        });

        // 让对端知道回包目标。
        client.send_to(b"hello", server_addr).unwrap();
        let event_count = std::cell::Cell::new(0usize);
        let acks = collect_fg63_acks(&client, 2000, 2, |_| {
            event_count.set(event_count.get() + 1);
        });
        sender.join().unwrap();
        assert_eq!(acks.len(), 2);
        assert_eq!(event_count.get(), 2);
        assert_eq!(acks[0].message, "first");
        assert_eq!(acks[0].stage, 1);
        assert_eq!(acks[1].message, "second");
        assert_eq!(acks[1].stage, 2);
    }

    #[test]
    fn returns_partial_fg63_acks_on_timeout() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let (_, peer) = server.recv_from(&mut buf).unwrap();
            server.send_to(b"first", peer).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        client.send_to(b"hello", server_addr).unwrap();
        let acks = collect_fg63_acks(&client, 200, 2, |_| {});
        sender.join().unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].message, "first");
    }

    #[test]
    fn fg63_callback_fires_when_first_arrives_while_waiting_for_second() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (first_seen_tx, first_seen_rx) = std::sync::mpsc::channel();
        let sender = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let (_, peer) = server.recv_from(&mut buf).unwrap();
            server.send_to(b"accepted", peer).unwrap();
            first_seen_rx
                .recv_timeout(Duration::from_millis(300))
                .expect("callback should fire before second datagram");
            server.send_to(b"finished", peer).unwrap();
        });
        client.send_to(b"hello", server_addr).unwrap();
        let started = Instant::now();
        let mut received = Vec::new();
        let mut first_seen = None;
        // 此测试专门验证收集函数在等待第二条回包期间会即时触发第一条回调。
        let acks = collect_fg63_acks(&client, 1000, 2, |ack| {
            let elapsed = started.elapsed();
            received.push((ack.stage, ack.message.clone()));
            if ack.stage == 1 {
                first_seen = Some(elapsed);
                let _ = first_seen_tx.send(());
            }
        });
        let elapsed = started.elapsed();
        sender.join().unwrap();
        assert_eq!(acks.len(), 2);
        assert_eq!(
            received,
            vec![(1, "accepted".to_string()), (2, "finished".to_string())]
        );
        assert!(
            first_seen.expect("first callback missed") < elapsed,
            "first callback should fire before second ack arrives"
        );
    }

    #[test]
    fn defaults_download_directory_below_program_dir() {
        assert_eq!(
            default_download_dir(Path::new("/tmp/fengyun")),
            "/tmp/fengyun/downloads"
        );
    }

    fn unique_temp_path(stem: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "fengyun-delete-test-{}-{}-{}",
            std::process::id(),
            n,
            stem
        ))
    }

    #[test]
    fn deletes_existing_local_file() {
        let path = unique_temp_path("existing.txt");
        fs::write(&path, b"test").unwrap();
        assert!(path.is_file());

        assert!(delete_local_file(path.to_string_lossy().into_owned()));
        assert!(!path.exists());
    }

    #[test]
    fn missing_local_file_returns_false() {
        let path = unique_temp_path("missing.txt");
        assert!(!delete_local_file(path.to_string_lossy().into_owned()));
        assert!(!delete_local_file(String::new()));
    }

    #[test]
    fn delete_local_file_does_not_remove_directory() {
        let path = unique_temp_path("directory");
        fs::create_dir(&path).unwrap();

        assert!(!delete_local_file(path.to_string_lossy().into_owned()));
        assert!(path.is_dir());
        fs::remove_dir(&path).unwrap();
    }
}
