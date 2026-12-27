//! 锋云 VOD 推包 / 触发升级协议实现
//!
//! 协议逆向来源:
//!   tcptransservice        TcpThread::receivePackage  (TCP 8098 文件接收)
//!   iotremoteupdateservice CommonChatObject::tellFengyunFG62 / GenerateFYAndSTBUpdateCommand_ToFYServer_FG62 (UDP 6402)
//!
//! 与 vodrev/tcp_push.py、vodrev/fg62_trigger.py 输出逐字节一致。

use md5::{Digest, Md5};
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

/// TCP 8098 数据全部写出后，等待服务端完成落盘/MD5 校验并返回 right/wrong 的默认时间。
/// 大包（上 GB）在设备上计算 MD5 可能超过 15 秒，默认给足 10 分钟。
pub const DEFAULT_PUSH_REPLY_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// 服务端黑名单 (TcpThread::receivePackage, 大小写不敏感); 命中会直接回 wrong 并断开
pub const BLACKLIST: &[&str] = &[
    "/evideoktv/desktop/desktop.exe",
    "/evideoktv/bin/controlpanel/controlpanel",
    "/evideoktv/bin/servicemanager/diskservice",
    "/evideoktv/sh/start_service.sh",
    "/evideoktv/sh/appinit.sh",
    "/evideoktv/sh/env.sh",
];

/// Qt4 QDataStream << QString: quint32 字节数(=2*字符数) + UTF-16BE
fn qstring(s: &str) -> Vec<u8> {
    let utf16: Vec<u16> = s.encode_utf16().collect();
    let mut out = Vec::with_capacity(4 + utf16.len() * 2);
    out.extend_from_slice(&((utf16.len() * 2) as u32).to_be_bytes());
    for u in utf16 {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

pub fn md5_hex_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
    Ok((hex, total))
}

fn build_header(remote_path: &str, md5_hex: &str, filesize: u64) -> Vec<u8> {
    let mut block = qstring(remote_path);
    block.extend_from_slice(&qstring(md5_hex));
    let total = 16 + block.len() as i64 + filesize as i64;
    let mut hdr = Vec::with_capacity(16 + block.len());
    hdr.extend_from_slice(&total.to_be_bytes()); // qint64 total
    hdr.extend_from_slice(&(block.len() as i64).to_be_bytes()); // qint64 blockLen
    hdr.extend_from_slice(&block);
    hdr
}

/// 向 tcptransservice 推送文件。成功返回 Ok("right")。
///
/// * 头块一次发完;
/// * 文件体分块并带间隔(让服务端每次 readyRead 都能消费);
/// * 目标已存在且 md5 一致时, 服务端会立刻回 right 并断开。
pub fn tcp_push<F: FnMut(u64, u64)>(
    host: &str,
    port: u16,
    local: &Path,
    remote: &str,
    chunk: usize,
    delay_ms: u64,
    reply_timeout_ms: u64,
    mut on_progress: F,
) -> Result<String, String> {
    if BLACKLIST.iter().any(|b| b.eq_ignore_ascii_case(remote)) {
        return Err(format!("路径在服务端黑名单中, 会被拒收: {}", remote));
    }
    let (md5_hex, size) = md5_hex_file(local).map_err(|e| format!("读本地文件失败: {e}"))?;
    let mut f = File::open(local).map_err(|e| format!("打开文件失败: {e}"))?;
    tcp_push_reader(
        host,
        port,
        &mut f,
        &md5_hex,
        size,
        remote,
        chunk,
        delay_ms,
        reply_timeout_ms,
        &mut on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn tcp_push_reader<R: Read, F: FnMut(u64, u64)>(
    host: &str,
    port: u16,
    reader: &mut R,
    md5_hex: &str,
    size: u64,
    remote: &str,
    chunk: usize,
    delay_ms: u64,
    reply_timeout_ms: u64,
    on_progress: &mut F,
) -> Result<String, String> {
    let hdr = build_header(remote, md5_hex, size);

    let mut stream =
        TcpStream::connect((host, port)).map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
    stream.set_nodelay(true).ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok();

    stream
        .write_all(&hdr)
        .map_err(|e| format!("发送头失败: {e}"))?;
    on_progress(0, size);

    // 若目标已存在且 md5 一致, 服务端会立刻回 right 并断开 —— 不必再发数据
    if let Some(reply) = try_read_reply(&mut stream, 500) {
        on_progress(size, size);
        return Ok(reply);
    }

    let mut sent = 0u64;
    let mut buf = vec![0u8; chunk.max(1024)];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读数据失败: {e}"))?;
        if n == 0 {
            break;
        }
        if let Err(e) = stream.write_all(&buf[..n]) {
            // 可能对端已经回 wrong 并断开
            if let Some(reply) = try_read_reply(&mut stream, 300) {
                return Ok(reply);
            }
            return Err(format!("发送数据失败(已发 {sent} 字节): {e}"));
        }
        sent += n as u64;
        on_progress(sent, size);
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
    }

    // 服务端要等文件全部收完才同步计算 MD5，之后才回 right/wrong；发送 100MB/GB
    // 级升级包时设备上计算、重命名可能超过 15 秒，所以按调用方配置等待，
    // 不再硬编码 15 秒。
    let reply_timeout_ms = reply_timeout_ms.max(1000);
    stream
        .set_read_timeout(Some(Duration::from_millis(reply_timeout_ms)))
        .ok();
    try_read_reply(&mut stream, reply_timeout_ms).ok_or_else(|| {
        format!(
            "等待服务端应答超时（已等待 {} 秒，仍未收到 right/wrong）",
            reply_timeout_ms / 1000
        )
    })
}

/// 测试目标主机的 tcptransservice 端口是否可以建立 TCP 连接。
///
/// tcptransservice 的 8098 端口在建立连接后不会主动发数据，也不提供专门的“ping”报文。
/// 因此这里只做 TCP 三次握手，不发送任何文件协议数据，避免在服务器上创建临时文件。
pub fn tcp_connect_test(host: &str, port: u16, timeout_ms: u64) -> Result<(), String> {
    let timeout = Duration::from_millis(timeout_ms.max(100));
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析地址 {host}:{port} 失败: {e}"))?;

    let mut last_error = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                // 能建立连接即说明服务端口可达；这里不发送任何数据，避免触发文件协议解析。
                let _ = stream.set_nodelay(true);
                return Ok(());
            }
            Err(e) => last_error = Some(e),
        }
    }

    Err(match last_error {
        Some(e) => format!("连接 {host}:{port} 失败: {e}"),
        None => format!("无法解析目标地址 {host}:{port}"),
    })
}

fn try_read_reply(stream: &mut TcpStream, timeout_ms: u64) -> Option<String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut acc = Vec::new();
    let mut tmp = [0u8; 64];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let left = deadline - now;
        stream
            .set_read_timeout(Some(Duration::from_millis(left.as_millis().max(1) as u64)))
            .ok();
        match stream.read(&mut tmp) {
            Ok(0) => break, // 对端关闭
            Ok(n) => {
                acc.extend_from_slice(&tmp[..n]);
                let s = String::from_utf8_lossy(&acc).to_lowercase();
                if s.contains("right") || s.contains("wrong") {
                    return Some(String::from_utf8_lossy(&acc).trim().to_string());
                }
            }
            Err(_) => return None,
        }
    }
    if acc.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&acc).trim().to_string())
    }
}

pub struct Fg62File {
    pub fileid: String,
    pub name: String,
    pub url: String,
    pub filesize: u64,
    pub md5: String,
    pub updateversion: String,
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 解析 IPv4 目标和本机将要使用的源地址。
///
/// 服务端回包时使用 UDP 源地址 + FG62 的 returnport；这里额外把真实地址写入
/// head，保证匹配协议语义，也能兼容其他版本按 fromip/toip 回包的服务端。
pub fn ipv4_endpoints(host: &str, port: u16) -> std::io::Result<(String, String)> {
    let remote = (host, port)
        .to_socket_addrs()?
        .find(|addr| addr.is_ipv4())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "目标地址没有 IPv4 结果",
            )
        })?;
    // UDP connect 只用于让系统选择路由，不会发出任何数据包。
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    probe.connect(remote)?;
    let local = probe.local_addr()?;
    Ok((local.ip().to_string(), remote.ip().to_string()))
}

/// 构造 FG62 (属性顺序与程序 QXmlStreamWriter 写入顺序一致)。
///
/// `fromip` 为程序本机的发包地址，`toip` 为目标服务器地址；回包地址仍由
/// 服务端从 UDP 源地址和 `returnport` 决定。
pub fn fg62_xml(
    fromip: &str,
    toip: &str,
    taskid: &str,
    autoupdate: bool,
    returnport: u16,
    taskfrom: &str,
    packtype: &str,
    files: &[Fg62File],
) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\"?>\n<message>\n");
    s.push_str(&format!(
        "  <head packtype=\"{}\" fromip=\"{}\" toip=\"{}\" sessionid=\"0\"/>\n",
        xml_escape(packtype),
        xml_escape(fromip),
        xml_escape(toip)
    ));
    s.push_str(&format!(
        "  <body cmdid=\"FG62\" taskid=\"{}\" autoupdate=\"{}\" returnport=\"{}\" taskfrom=\"{}\">\n",
        xml_escape(taskid),
        if autoupdate { 1 } else { 0 },
        returnport,
        xml_escape(taskfrom)
    ));
    s.push_str(&format!("    <resource filecount=\"{}\">\n", files.len()));
    for f in files {
        s.push_str(&format!(
            "      <file fileid=\"{}\" name=\"{}\" url=\"{}\" filesize=\"{}\" md5=\"{}\" updateversion=\"{}\"/>\n",
            xml_escape(&f.fileid),
            xml_escape(&f.name),
            xml_escape(&f.url),
            f.filesize,
            xml_escape(&f.md5),
            xml_escape(&f.updateversion)
        ));
    }
    s.push_str("    </resource>\n  </body>\n</message>\n");
    s
}

/// 把 FG62 XML 封装成 KMProtocolObject 的 UDP 帧:
///   "KM" + u32 小端(负载字节数) + 0x01 0x00 + 负载
/// 与 KMProtocolObject::AddHeadToPackage(QString, QByteArray&) 一致;
/// 负载是 QString::toAscii(), 非 ASCII 字符会变成 '?'。
pub fn frame_km(xml: &str) -> Vec<u8> {
    let ascii: Vec<u8> = xml
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    let mut out = Vec::with_capacity(8 + ascii.len());
    out.extend_from_slice(b"KM");
    out.extend_from_slice(&(ascii.len() as u32).to_le_bytes());
    out.push(0x01);
    out.push(0x00);
    out.extend_from_slice(&ascii);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qstring_layout_is_qt4_utf16be() {
        let b = qstring("A");
        assert_eq!(b, vec![0, 0, 0, 2, 0, 65]);
    }

    #[test]
    fn km_frame_layout() {
        let f = frame_km("<x/>");
        assert_eq!(&f[0..2], b"KM");
        assert_eq!(u32::from_le_bytes(f[2..6].try_into().unwrap()) as usize, 4);
        assert_eq!(&f[6..8], &[0x01, 0x00]);
        assert_eq!(&f[8..], b"<x/>");
    }

    #[test]
    fn header_totals_match() {
        let h = build_header("/a/b", "0123456789abcdef0123456789abcdef", 100);
        let total = i64::from_be_bytes(h[0..8].try_into().unwrap());
        let block = i64::from_be_bytes(h[8..16].try_into().unwrap());
        assert_eq!(block as usize, h.len() - 16);
        assert_eq!(total, 16 + block + 100);
    }

    #[test]
    fn fg62_xml_uses_real_endpoints_and_return_port() {
        let xml = fg62_xml(
            "192.168.1.20",
            "192.168.10.3",
            "123456",
            true,
            9937,
            "1",
            "91",
            &[],
        );
        assert!(xml.contains("fromip=\"192.168.1.20\" toip=\"192.168.10.3\""));
        assert!(xml.contains("returnport=\"9937\""));
        assert!(xml.contains("autoupdate=\"1\""));
    }

    #[test]
    fn fg62_xml_sets_autoupdate_from_boolean() {
        let xml = fg62_xml(
            "192.168.1.20",
            "192.168.10.3",
            "123456",
            false,
            9937,
            "1",
            "91",
            &[],
        );
        assert!(xml.contains("autoupdate=\"0\""));
    }

    #[test]
    fn resolves_ipv4_endpoints_for_loopback() {
        let (local, remote) = ipv4_endpoints("127.0.0.1", 6402).unwrap();
        assert_eq!(local, "127.0.0.1");
        assert_eq!(remote, "127.0.0.1");
    }

    #[test]
    fn tcp_connect_test_detects_open_and_closed_ports() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        tcp_connect_test("127.0.0.1", port, 1000).unwrap();

        let closed_port = {
            let temp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            temp.local_addr().unwrap().port()
        };
        assert!(tcp_connect_test("127.0.0.1", closed_port, 300).is_err());
    }

    #[test]
    fn tcp_push_waits_for_delayed_final_reply_using_configured_timeout() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let payload = b"delayed-reply-test";
        let temp = std::env::temp_dir().join(format!(
            "fengyun-tcp-push-delayed-{}-{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&temp, payload).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut total_bytes = [0u8; 8];
            stream.read_exact(&mut total_bytes).unwrap();
            let total = i64::from_be_bytes(total_bytes) as usize;
            let mut rest = vec![0u8; total - 8];
            stream.read_exact(&mut rest).unwrap();
            // 模拟设备收完文件后同步计算 MD5：超过原先 15 秒硬编码限制。
            std::thread::sleep(Duration::from_millis(350));
            stream.write_all(b"right").unwrap();
        });
        let reply = tcp_push(
            "127.0.0.1",
            address.port(),
            &temp,
            "/tmp/delayed-reply-test.bin",
            1024,
            0,
            2000,
            |_, _| {},
        )
        .unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_file(&temp);
        assert_eq!(reply, "right");
    }

    #[test]
    fn tcp_push_reports_reply_timeout_when_server_never_answers() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let temp = std::env::temp_dir().join(format!(
            "fengyun-tcp-push-no-reply-{}-{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&temp, b"no-reply-test").unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut total_bytes = [0u8; 8];
            stream.read_exact(&mut total_bytes).unwrap();
            let total = i64::from_be_bytes(total_bytes) as usize;
            let mut rest = vec![0u8; total - 8];
            stream.read_exact(&mut rest).unwrap();
            // 不返回 right/wrong，保持连接直到客户端超时。
            std::thread::sleep(Duration::from_millis(500));
        });
        let error = tcp_push(
            "127.0.0.1",
            address.port(),
            &temp,
            "/tmp/no-reply-test.bin",
            1024,
            0,
            200,
            |_, _| {},
        )
        .unwrap_err();
        server.join().unwrap();
        let _ = std::fs::remove_file(&temp);
        assert!(
            error.contains("等待服务端应答超时"),
            "unexpected error: {error}"
        );
        assert!(
            error.contains("1 秒"),
            "timeout should report effective wait: {error}"
        );
    }
}
