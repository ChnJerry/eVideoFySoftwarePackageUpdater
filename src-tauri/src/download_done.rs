//! 通过 HTTP 9166 轮询远程升级服务生成的 `download.done` 标记。
//!
//! 设备的新版远程升级服务在下载、MD5 校验完成并启动升级中心前，会执行
//! `touch /evideoktv/bin/remoteupdate/temp/download.done`。由于第二次 FG63
//! 被固定发往设备本机 127.0.0.1，工具改用该标记文件判定下载完成。
//! HTTP 服务的文档根是 `/evideoktv`，因此 URL 路径不带 `/evideoktv` 前缀。

use super::DownloadDoneStatus;
use std::time::{Duration, Instant};

pub fn build_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(timeout_ms.max(200)))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

/// 只用于设备 HTTP 服务的 `Last-Modified`（IMF-fixdate），返回 Unix 毫秒时间戳。
pub fn parse_http_date_ms(value: &str) -> Option<u64> {
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = value.split_whitespace();
    let weekday = parts.next()?;
    if weekday.len() < 3 || !weekday.ends_with(',') {
        return None;
    }
    let day: i64 = parts.next()?.parse().ok()?;
    let month_str = parts.next()?;
    let month = months.iter().position(|m| *m == month_str)? as i64 + 1;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut hms = parts.next()?.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    if parts.next()? != "GMT"
        || parts.next().is_some()
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    // 公历日期转 Unix 天数（days from civil）。
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let seconds = days.checked_mul(86400)? + hour * 3600 + minute * 60 + second;
    if seconds < 0 {
        return None;
    }
    seconds.checked_mul(1000).map(|ms| ms as u64)
}

fn done_url(host: &str, http_port: u16) -> String {
    format!("http://{host}:{http_port}/bin/remoteupdate/temp/download.done")
}

pub async fn check_one(
    client: &reqwest::Client,
    host: &str,
    http_port: u16,
    timeout_ms: u64,
) -> DownloadDoneStatus {
    if host.is_empty() {
        return DownloadDoneStatus {
            host: host.to_string(),
            exists: false,
            last_modified: None,
            error: Some("host 不能为空".to_string()),
        };
    }
    let url = done_url(host, http_port);
    let result = tokio::time::timeout(
        Duration::from_millis(timeout_ms.max(200)),
        client.head(&url).send(),
    )
    .await;
    match result {
        Ok(Ok(response)) if response.status().is_success() => DownloadDoneStatus {
            host: host.to_string(),
            exists: true,
            last_modified: response
                .headers()
                .get(reqwest::header::LAST_MODIFIED)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            error: None,
        },
        Ok(Ok(response)) if response.status().as_u16() == 404 => DownloadDoneStatus {
            host: host.to_string(),
            exists: false,
            last_modified: None,
            error: None,
        },
        Ok(Ok(response)) => DownloadDoneStatus {
            host: host.to_string(),
            exists: false,
            last_modified: None,
            error: Some(format!("HTTP {} ({url})", response.status())),
        },
        Ok(Err(e)) => DownloadDoneStatus {
            host: host.to_string(),
            exists: false,
            last_modified: None,
            error: Some(format!("请求 {url} 失败: {e}")),
        },
        Err(_) => DownloadDoneStatus {
            host: host.to_string(),
            exists: false,
            last_modified: None,
            error: Some(format!("请求 {url} 超时")),
        },
    }
}

fn is_fresh_done(status: &DownloadDoneStatus, old_mtime_ms: Option<u64>) -> bool {
    if !status.exists || status.error.is_some() {
        return false;
    }
    match (old_mtime_ms, status.last_modified.as_deref()) {
        (Some(old), Some(header)) => parse_http_date_ms(header).is_some_and(|new| new > old),
        (Some(_), None) => false,
        (None, _) => true,
    }
}

/// 轮询所有主机。返回与 `hosts` 顺序一致的状态；超时未出现的设备为 `exists=false`
/// 且 `error` 说明超时。每台设备独立保留首次成功状态。
pub async fn wait_for_done(
    client: &reqwest::Client,
    hosts: &[String],
    http_port: u16,
    poll_ms: u64,
    timeout_ms: u64,
    not_before_ms: Option<&[Option<u64>]>,
) -> Vec<DownloadDoneStatus> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut results: Vec<Option<DownloadDoneStatus>> = vec![None; hosts.len()];
    loop {
        let mut pending_indices = Vec::new();
        for (index, host) in hosts.iter().enumerate() {
            if results[index].is_some() {
                continue;
            }
            let status = check_one(client, host, http_port, 3_000).await;
            let baseline = not_before_ms.and_then(|values| values.get(index).copied().flatten());
            if is_fresh_done(&status, baseline) {
                results[index] = Some(status);
            } else if Instant::now() >= deadline {
                results[index] = Some(DownloadDoneStatus {
                    host: host.clone(),
                    exists: false,
                    last_modified: status.last_modified,
                    error: Some(match status.error {
                        Some(e) => e,
                        None if status.exists => {
                            "download.done 已存在但不是本次升级生成的新标记".to_string()
                        }
                        None => "等待 download.done 超时".to_string(),
                    }),
                });
            } else {
                pending_indices.push(index);
            }
        }
        let all_done = results.iter().all(Option::is_some);
        if all_done {
            break;
        }
        if Instant::now() >= deadline {
            for (index, slot) in results.iter_mut().enumerate() {
                if slot.is_none() {
                    *slot = Some(DownloadDoneStatus {
                        host: hosts[index].clone(),
                        exists: false,
                        last_modified: None,
                        error: Some("等待 download.done 超时".to_string()),
                    });
                }
            }
            break;
        }
        if pending_indices.is_empty() {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(Duration::from_millis(
            poll_ms.min(left.as_millis().max(1) as u64),
        ))
        .await;
    }
    results
        .into_iter()
        .enumerate()
        .map(|(i, status)| {
            status.unwrap_or_else(|| DownloadDoneStatus {
                host: hosts[i].clone(),
                exists: false,
                last_modified: None,
                error: Some("等待 download.done 超时".to_string()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn serve_responses(
        port: u16,
        ready: Arc<AtomicBool>,
        started_requests: Arc<std::sync::atomic::AtomicUsize>,
        server: TcpListener,
    ) -> std::thread::JoinHandle<()> {
        server.set_nonblocking(true).expect("listener nonblocking");
        std::thread::spawn(move || loop {
            match server.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(500)))
                        .ok();
                    let mut request = [0u8; 1024];
                    let n = stream.read(&mut request).unwrap_or(0);
                    let req = String::from_utf8_lossy(&request[..n]);
                    assert!(req.starts_with("HEAD /bin/remoteupdate/temp/download.done "));
                    started_requests.fetch_add(1, Ordering::SeqCst);
                    if ready.load(Ordering::SeqCst) {
                        let body = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nLast-Modified: Sun, 27 Dec 2026 00:44:30 GMT\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(body.as_bytes());
                    } else {
                        let body = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(body.as_bytes());
                    }
                    let _ = port;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        })
    }

    #[test]
    fn parses_imf_fixdate() {
        // Sun, 27 Dec 2026 00:44:30 GMT -> 1798332270 sec
        assert_eq!(
            parse_http_date_ms("Sun, 27 Dec 2026 00:44:30 GMT"),
            Some(1_798_332_270_000)
        );
        assert_eq!(
            parse_http_date_ms("Sat, 26 Dec 2026 16:33:10 GMT"),
            Some(1_798_302_790_000)
        );
        assert_eq!(parse_http_date_ms("not a date"), None);
        assert_eq!(parse_http_date_ms("Sun, 27 Dec 2026 00:44:30 UTC"), None);
    }

    #[test]
    fn fresh_done_requires_strictly_newer_mtime() {
        let status = DownloadDoneStatus {
            host: "127.0.0.1".into(),
            exists: true,
            last_modified: Some("Sun, 27 Dec 2026 00:44:30 GMT".into()),
            error: None,
        };
        let stamp = parse_http_date_ms("Sun, 27 Dec 2026 00:44:30 GMT").unwrap();
        assert!(is_fresh_done(&status, None));
        assert!(!is_fresh_done(&status, Some(stamp)));
        assert!(is_fresh_done(&status, Some(stamp - 1)));
        assert!(!is_fresh_done(&status, Some(stamp + 1)));
    }

    #[tokio::test]
    async fn check_download_done_reports_404_and_200() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ready = Arc::new(AtomicBool::new(false));
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _server = serve_responses(port, ready.clone(), started.clone(), listener);
        let client = build_client(1000).unwrap();
        let before = check_one(&client, "127.0.0.1", port, 1000).await;
        assert!(!before.exists);
        assert!(before.error.is_none());
        ready.store(true, Ordering::SeqCst);
        let after = check_one(&client, "127.0.0.1", port, 1000).await;
        assert!(after.exists);
        assert!(after.last_modified.is_some());
        assert!(started.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn wait_for_done_polls_until_file_appears() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ready = Arc::new(AtomicBool::new(false));
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _server = serve_responses(port, ready.clone(), started.clone(), listener);
        let ready_clone = ready.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            ready_clone.store(true, Ordering::SeqCst);
        });
        let client = build_client(1000).unwrap();
        let result = wait_for_done(&client, &["127.0.0.1".to_string()], port, 50, 2000, None).await;
        assert_eq!(result.len(), 1);
        assert!(result[0].exists, "error: {:?}", result[0].error);
        assert!(started.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn wait_for_done_reports_timeout_and_keeps_old_marker_unaccepted() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ready = Arc::new(AtomicBool::new(false));
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _server = serve_responses(port, ready.clone(), started.clone(), listener);
        // 让服务端一直返回旧时间戳，早于本次升级基线，必须等待到超时。
        let client = build_client(1000).unwrap();
        let old = parse_http_date_ms("Sat, 26 Dec 2026 16:44:30 GMT").unwrap();
        let result = wait_for_done(
            &client,
            &["127.0.0.1".to_string()],
            port,
            50,
            260,
            Some(&[Some(old + 1_000_000)]),
        )
        .await;
        assert_eq!(result.len(), 1);
        assert!(!result[0].exists);
        assert!(result[0].error.as_deref().unwrap_or("").contains("超时"));
    }
}
