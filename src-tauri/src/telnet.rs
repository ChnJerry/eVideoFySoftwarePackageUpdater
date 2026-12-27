//! 最小化 Telnet 客户端，用于通过设备已有的 telnetd 登录 shell 删除文件。
//!
//! 只实现删除所需的部分：Telnet 选项协商、登录提示识别、发送命令、解析 shell
//! 退出码。传输使用阻塞 `TcpStream`，由 Tauri 的 `spawn_blocking` 调度。

use serde::Serialize;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const DEFAULT_TELNET_PORT: u16 = 23;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const MIN_TIMEOUT_MS: u64 = 500;
const MAX_TIMEOUT_MS: u64 = 300_000;
const MAX_PATH_BYTES: usize = 3000;

const READY_MARKER: &str = "__TELNET_READY__";
const DONE_MARKER: &str = "__TELNET_DONE__";
const READY_COMMAND: &str = "echo \"__TELNET_\"\"READY__\"";

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const OPT_ECHO: u8 = 1;
const OPT_SUPPRESS_GO_AHEAD: u8 = 3;

/// 单个文件的删除结果。`exit_code` 是服务器 shell 中 `rm` 的 `$?`。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TelnetDeleteFileResult {
    pub path: String,
    pub exit_code: Option<i32>,
    pub success: bool,
}

/// telnet 删除任务的完整结果。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TelnetDeleteResult {
    pub host: String,
    pub port: u16,
    pub success: bool,
    pub files: Vec<TelnetDeleteFileResult>,
    /// 服务端回显/输出。密码不会出现在这里。
    pub transcript: String,
}

/// 校验并规范化单次调用参数。
pub fn normalize_timeout_ms(timeout_ms: Option<u64>) -> u64 {
    timeout_ms
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

fn validate_inputs(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    paths: &[String],
) -> Result<(), String> {
    if host.trim().is_empty() {
        return Err("host 不能为空".to_string());
    }
    if port == 0 {
        return Err("port 必须在 1..=65535 范围内".to_string());
    }
    for (name, value) in [("username", username), ("password", password)] {
        if value.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
            return Err(format!("{name} 不能包含 NUL/CR/LF 控制字符"));
        }
    }
    if paths.is_empty() {
        return Err("paths 不能为空".to_string());
    }
    for path in paths {
        if path.is_empty() {
            return Err("待删除路径不能为空".to_string());
        }
        if !path.starts_with('/') {
            return Err(format!("待删除路径必须是绝对路径: {path}"));
        }
        if path.ends_with('/') {
            return Err(format!("只支持删除文件，不支持目录路径: {path}"));
        }
        if path.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
            return Err(format!("待删除路径包含非法控制字符: {path:?}"));
        }
        if path.len() > MAX_PATH_BYTES {
            return Err(format!(
                "待删除路径过长（{} 字节，最大 {MAX_PATH_BYTES}）",
                path.len()
            ));
        }
    }
    Ok(())
}

fn shell_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// 构造单个文件的删除命令。
///
/// 标记字符串故意在输入命令里拆成相邻的两个引号字符串
/// (`"__TELNET_""DONE__$?"`)，这样终端回显的命令本身不会包含完整标记，
/// 只有 shell 真正执行 `echo` 后才出现 `__TELNET_DONE__<退出码>`。
fn build_rm_command(path: &str) -> String {
    format!(
        "rm -f -- {} ; echo \"__TELNET_\"\"DONE__$?\"",
        shell_quote(path)
    )
}

fn parse_done_exit_code(text: &str) -> Option<i32> {
    let index = text.rfind(DONE_MARKER)?;
    let rest = &text[index + DONE_MARKER.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i32>().ok()
}

fn redact(text: &str, password: &str) -> String {
    if password.is_empty() {
        text.to_string()
    } else {
        text.replace(password, "***")
    }
}

fn transcript_text(bytes: &[u8], password: &str) -> String {
    redact(&String::from_utf8_lossy(bytes), password)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginState {
    Unknown,
    Login,
    Password,
    Shell,
    Failed,
}

fn strip_terminal_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut previous = '\0';
                    for next in chars.by_ref() {
                        if next == '\u{7}' || (previous == '\u{1b}' && next == '\\') {
                            break;
                        }
                        previous = next;
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else if ch == '\u{8}' {
            out.pop();
        } else if ch != '\0' {
            out.push(ch);
        }
    }
    out
}

fn last_nonempty_line(text: &str) -> String {
    text.rsplit(['\r', '\n'])
        .find_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                None
            } else {
                Some(line.to_string())
            }
        })
        .unwrap_or_default()
}

fn is_shell_prompt(line: &str) -> bool {
    let line = line.trim_end();
    !line.is_empty()
        && line.len() <= 200
        && (line.ends_with('#') || line.ends_with('$') || line.ends_with('>'))
}

fn detect_login_state(text: &str) -> LoginState {
    let plain = strip_terminal_sequences(text);
    let lower = plain.to_ascii_lowercase();
    for marker in [
        "login incorrect",
        "login failed",
        "authentication failed",
        "incorrect password",
        "permission denied",
    ] {
        if lower.contains(marker) {
            return LoginState::Failed;
        }
    }
    let line = last_nonempty_line(&plain).to_ascii_lowercase();
    if line.ends_with("login:")
        || line.ends_with("username:")
        || line.ends_with("user name:")
        || line.ends_with("user:")
    {
        return LoginState::Login;
    }
    if line.ends_with("password:") || line.ends_with("passwd:") {
        return LoginState::Password;
    }
    if is_shell_prompt(&line) {
        return LoginState::Shell;
    }
    LoginState::Unknown
}

#[derive(Debug, Clone, Copy)]
enum CodecState {
    Data,
    Iac,
    Negotiation(u8),
    Subnegotiation,
    SubnegotiationIac,
}

/// 从 telnet 字节流中剥离 IAC 协商，并生成对端期望的选项回复。
struct TelnetCodec {
    state: CodecState,
}

impl TelnetCodec {
    fn new() -> Self {
        Self {
            state: CodecState::Data,
        }
    }

    fn feed(&mut self, input: &[u8], replies: &mut Vec<u8>) -> Vec<u8> {
        let mut output = Vec::with_capacity(input.len());
        for &byte in input {
            match self.state {
                CodecState::Data => {
                    if byte == IAC {
                        self.state = CodecState::Iac;
                    } else {
                        output.push(byte);
                    }
                }
                CodecState::Iac => match byte {
                    IAC => {
                        output.push(IAC);
                        self.state = CodecState::Data;
                    }
                    SB => self.state = CodecState::Subnegotiation,
                    WILL | WONT | DO | DONT => {
                        self.state = CodecState::Negotiation(byte);
                    }
                    _ => self.state = CodecState::Data,
                },
                CodecState::Negotiation(command) => {
                    let response = match command {
                        // 服务端负责回显并进入字符模式即可；其余选项全部拒绝。
                        WILL if byte == OPT_ECHO || byte == OPT_SUPPRESS_GO_AHEAD => DO,
                        WILL => DONT,
                        WONT => DONT,
                        DO | DONT => WONT,
                        _ => WONT,
                    };
                    replies.extend_from_slice(&[IAC, response, byte]);
                    self.state = CodecState::Data;
                }
                CodecState::Subnegotiation => {
                    if byte == IAC {
                        self.state = CodecState::SubnegotiationIac;
                    }
                }
                CodecState::SubnegotiationIac => {
                    if byte == SE {
                        self.state = CodecState::Data;
                    } else if byte == IAC {
                        self.state = CodecState::SubnegotiationIac;
                    } else {
                        self.state = CodecState::Subnegotiation;
                    }
                }
            }
        }
        output
    }
}

struct TelnetConnection {
    stream: TcpStream,
    codec: TelnetCodec,
}

impl TelnetConnection {
    fn connect(host: &str, port: u16, timeout: Duration) -> Result<Self, String> {
        let addresses: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("解析 telnet 地址 {host}:{port} 失败: {e}"))?
            .collect();
        if addresses.is_empty() {
            return Err(format!("telnet 地址 {host}:{port} 没有可用结果"));
        }
        let mut last_error = None;
        let mut stream = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let stream = stream.ok_or_else(|| {
            format!(
                "连接 telnet {host}:{port} 失败: {}",
                last_error
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "未知错误".to_string())
            )
        })?;
        stream.set_nodelay(true).ok();
        stream
            .set_write_timeout(Some(timeout.max(Duration::from_millis(500))))
            .ok();
        Ok(Self {
            stream,
            codec: TelnetCodec::new(),
        })
    }

    fn send_line(&mut self, line: &str) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(line.len() + 4);
        for &byte in line.as_bytes() {
            if byte == IAC {
                bytes.push(IAC);
            }
            bytes.push(byte);
        }
        bytes.extend_from_slice(b"\r\n");
        self.stream
            .write_all(&bytes)
            .map_err(|e| format!("发送 telnet 命令失败: {e}"))
    }

    /// 读取一次并处理其中的 telnet 协商。超时返回 `Ok(0)`，对端关闭返回错误。
    fn read_once(&mut self, transcript: &mut Vec<u8>, wait: Duration) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(wait))?;
        let mut raw = [0u8; 2048];
        match self.stream.read(&mut raw) {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "telnet 连接已被服务器关闭",
            )),
            Ok(n) => {
                let mut replies = Vec::new();
                let clean = self.codec.feed(&raw[..n], &mut replies);
                if !replies.is_empty() {
                    self.stream.write_all(&replies)?;
                }
                transcript.extend_from_slice(&clean);
                Ok(n)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(0)
            }
            Err(error) => Err(error),
        }
    }

    fn wait_until<F>(
        &mut self,
        transcript: &mut Vec<u8>,
        start: usize,
        deadline: Instant,
        predicate: F,
    ) -> Result<bool, String>
    where
        F: Fn(&str) -> bool,
    {
        loop {
            let tail = transcript_text(&transcript[start..], "");
            if predicate(&tail) {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            let wait = (deadline - now).min(Duration::from_millis(100));
            self.read_once(transcript, wait.max(Duration::from_millis(1)))
                .map_err(|e| format!("读取 telnet 输出失败: {e}"))?;
        }
    }
}

fn login_state(transcript: &[u8]) -> LoginState {
    detect_login_state(&String::from_utf8_lossy(transcript))
}

fn run_session(
    connection: &mut TelnetConnection,
    transcript: &mut Vec<u8>,
    username: &str,
    password: &str,
    paths: &[String],
    timeout: Duration,
) -> Result<Vec<TelnetDeleteFileResult>, String> {
    // 1. 等待初始登录提示；如果设备直接进入 shell 也在这里识别。
    let mut state = {
        let deadline = Instant::now() + timeout;
        connection.wait_until(transcript, 0, deadline, |text| {
            detect_login_state(text) != LoginState::Unknown
        })?;
        login_state(transcript)
    };
    if state == LoginState::Unknown {
        return Err(
            "等待 telnet 登录提示超时（未识别到 login:/password:/shell 提示符）".to_string(),
        );
    }
    if state == LoginState::Failed {
        return Err("telnet 登录失败".to_string());
    }

    // 2. 有的 telnetd 直接进入 shell，有的先 login: 再 Password:。
    if state == LoginState::Login {
        if username.is_empty() {
            return Err("服务器要求输入用户名，username 不能为空".to_string());
        }
        let start = transcript.len();
        connection.send_line(username)?;
        let deadline = Instant::now() + timeout;
        connection.wait_until(transcript, start, deadline, |text| {
            detect_login_state(text) != LoginState::Unknown
        })?;
        state = login_state(transcript);
        if state == LoginState::Failed || state == LoginState::Login {
            return Err("telnet 登录被服务器拒绝".to_string());
        }
    }

    if state == LoginState::Password {
        let start = transcript.len();
        connection.send_line(password)?;
        let deadline = Instant::now() + timeout;
        connection.wait_until(transcript, start, deadline, |text| {
            matches!(
                detect_login_state(text),
                LoginState::Shell | LoginState::Failed | LoginState::Login
            )
        })?;
        state = login_state(transcript);
        if state == LoginState::Failed || state == LoginState::Login {
            return Err("telnet 登录失败（用户名或密码不正确）".to_string());
        }
    }

    if state != LoginState::Shell {
        return Err("telnet 登录后未检测到 shell 提示符".to_string());
    }

    // 3. 用一条不会在回显中直接出现完整标记的命令确认 shell 可执行。
    let start = transcript.len();
    connection.send_line(READY_COMMAND)?;
    let deadline = Instant::now() + timeout;
    if !connection.wait_until(transcript, start, deadline, |text| {
        text.contains(READY_MARKER)
    })? {
        return Err("已登录，但等待 shell 探测命令输出超时".to_string());
    }

    // 4. 每个文件单独发一条命令，避免长路径列表超过终端行缓冲；退出码使用
    //    `$?` 获取，只有 shell 真正执行后才出现完整完成标记。
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let start = transcript.len();
        let command = build_rm_command(path);
        connection.send_line(&command)?;
        let deadline = Instant::now() + timeout;
        if !connection.wait_until(transcript, start, deadline, |text| {
            parse_done_exit_code(text).is_some()
        })? {
            return Err(format!("等待删除命令完成超时: {path}"));
        }
        let tail = transcript_text(&transcript[start..], "");
        let exit_code =
            parse_done_exit_code(&tail).ok_or_else(|| format!("无法解析删除命令退出码: {path}"))?;
        files.push(TelnetDeleteFileResult {
            path: path.clone(),
            exit_code: Some(exit_code),
            success: exit_code == 0,
        });
    }

    let _ = connection.send_line("exit");
    Ok(files)
}

/// 通过服务器已有的 telnet 服务逐个删除文件。
///
/// `paths` 是服务器上的绝对文件路径。每个路径在 shell 中作为单引号字面量传给
/// `rm -f --`，所以空格、引号、分号等不会成为额外命令或通配符。`rm -f` 对不存在
/// 的文件也返回 0，调用方应把 `success = true` 理解为“删除命令执行成功或文件已不存在”。
pub fn delete_files(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    paths: &[String],
    timeout_ms: u64,
) -> Result<TelnetDeleteResult, String> {
    validate_inputs(host, port, username, password, paths)?;
    let timeout = Duration::from_millis(timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS));
    let mut connection = TelnetConnection::connect(host.trim(), port, timeout)?;
    let mut transcript = Vec::new();
    match run_session(
        &mut connection,
        &mut transcript,
        username,
        password,
        paths,
        timeout,
    ) {
        Ok(files) => Ok(TelnetDeleteResult {
            host: host.trim().to_string(),
            port,
            success: files.iter().all(|file| file.success),
            files,
            transcript: transcript_text(&transcript, password),
        }),
        Err(error) => Err(format!(
            "{error}\n--- telnet 交互记录 ---\n{}",
            transcript_text(&transcript, password)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn read_line(stream: &mut TcpStream, pending: &mut Vec<u8>) -> String {
        loop {
            if let Some(index) = pending.windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&pending[..index]).to_string();
                pending.drain(..index + 2);
                return line;
            }
            let mut buffer = [0u8; 256];
            let n = stream.read(&mut buffer).unwrap();
            assert!(n > 0, "client closed before sending a full line");
            pending.extend_from_slice(&buffer[..n]);
        }
    }

    #[test]
    fn codec_handles_split_negotiation_and_escaped_iac() {
        let mut codec = TelnetCodec::new();
        let mut replies = Vec::new();
        let first = codec.feed(&[b'a', IAC, WILL], &mut replies);
        assert_eq!(first, b"a");
        let second = codec.feed(&[OPT_ECHO, b'b', IAC, IAC, b'c'], &mut replies);
        assert_eq!(second, b"b\xffc");
        assert_eq!(replies, vec![IAC, DO, OPT_ECHO]);

        replies.clear();
        let third = codec.feed(
            &[IAC, DO, 31, IAC, WILL, OPT_SUPPRESS_GO_AHEAD],
            &mut replies,
        );
        assert!(third.is_empty());
        assert_eq!(replies, vec![IAC, WONT, 31, IAC, DO, OPT_SUPPRESS_GO_AHEAD]);
    }

    #[test]
    fn quotes_paths_as_single_shell_words() {
        assert_eq!(
            shell_quote("/evideoktv/download/a b'c;rm -rf /tmp/x"),
            "'/evideoktv/download/a b'\\''c;rm -rf /tmp/x'"
        );
        let command = build_rm_command("/evideoktv/download/a b.upk_EVS8500");
        assert_eq!(
            command,
            "rm -f -- '/evideoktv/download/a b.upk_EVS8500' ; echo \"__TELNET_\"\"DONE__$?\""
        );
        assert!(!command.contains(DONE_MARKER));
        assert!(!READY_COMMAND.contains(READY_MARKER));
    }

    #[test]
    fn rejects_relative_or_directory_paths() {
        let file = |path: &str| vec![path.to_string()];
        assert!(validate_inputs("127.0.0.1", 23, "root", "", &file("upk/a")).is_err());
        assert!(validate_inputs("127.0.0.1", 23, "root", "", &file("/tmp/a/")).is_err());
        assert!(validate_inputs("127.0.0.1", 23, "root", "", &file("/tmp/a\nrm")).is_err());
        assert!(validate_inputs("127.0.0.1", 23, "root", "", &[]).is_err());
        assert!(validate_inputs("127.0.0.1", 23, "root", "", &file("/tmp/a")).is_ok());
    }

    #[test]
    fn deletes_file_after_login() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let path = "/evideoktv/download/upk/a b'c.upk_EVS8500".to_string();
        let expected_command = build_rm_command(&path);
        let server_path = path.clone();
        let (tx, rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut pending = Vec::new();
            stream.write_all(b"login: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "root");
            stream.write_all(b"Password: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "s3cret!");
            stream.write_all(b"~ # ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), READY_COMMAND);
            stream.write_all(b"__TELNET_READY__\r\n~ # ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), expected_command);
            stream.write_all(b"__TELNET_DONE__0\r\n~ # ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "exit");
            tx.send(server_path).unwrap();
        });

        let result = delete_files(
            "127.0.0.1",
            address.port(),
            "root",
            "s3cret!",
            &[path.clone()],
            3000,
        )
        .unwrap();
        assert!(result.success);
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, path);
        assert_eq!(result.files[0].exit_code, Some(0));
        assert!(result.files[0].success);
        assert!(!result.transcript.contains("s3cret!"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), path);
        server.join().unwrap();
    }

    #[test]
    fn reports_login_failure_without_leaking_password() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut pending = Vec::new();
            stream.write_all(b"login: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "root");
            stream.write_all(b"Password: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "wrong-secret");
            stream.write_all(b"Login incorrect\r\nlogin: ").unwrap();
            thread::sleep(Duration::from_millis(100));
        });

        let error = delete_files(
            "127.0.0.1",
            address.port(),
            "root",
            "wrong-secret",
            &["/tmp/a".to_string()],
            3000,
        )
        .unwrap_err();
        assert!(error.contains("登录失败"), "unexpected error: {error}");
        assert!(!error.contains("wrong-secret"), "password leaked: {error}");
        server.join().unwrap();
    }

    #[test]
    fn reports_nonzero_remove_exit_code() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut pending = Vec::new();
            stream.write_all(b"login: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "root");
            stream.write_all(b"Password: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "secret");
            stream.write_all(b"# ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), READY_COMMAND);
            stream.write_all(b"__TELNET_READY__\r\n# ").unwrap();
            assert_eq!(
                read_line(&mut stream, &mut pending),
                build_rm_command("/tmp/readonly")
            );
            stream
                .write_all(b"rm: can't remove '/tmp/readonly': Permission denied\r\n__TELNET_DONE__1\r\n# ")
                .unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "exit");
        });

        let result = delete_files(
            "127.0.0.1",
            address.port(),
            "root",
            "secret",
            &["/tmp/readonly".to_string()],
            3000,
        )
        .unwrap();
        assert!(!result.success);
        assert_eq!(result.files[0].exit_code, Some(1));
        assert!(!result.files[0].success);
        assert!(result.transcript.contains("Permission denied"));
        assert!(!result.transcript.contains("secret"));
        server.join().unwrap();
    }

    #[test]
    fn deletes_files_with_empty_password_and_crlf_prompt() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let paths = vec![
            "/evideoktv/usr/pcpushpackages/one.upk_EVS8500".to_string(),
            "/evideoktv/usr/pcpushpackages/two.upk_EVS8500".to_string(),
        ];
        let expected_paths = paths.clone();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut pending = Vec::new();
            stream.write_all(b"buildroot login: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "root");
            stream.write_all(b"\r\nPassword: ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), "");
            stream.write_all(b"\r\n# ").unwrap();
            assert_eq!(read_line(&mut stream, &mut pending), READY_COMMAND);
            stream.write_all(b"__TELNET_READY__\r\n# ").unwrap();
            for path in &expected_paths {
                assert_eq!(read_line(&mut stream, &mut pending), build_rm_command(path));
                stream.write_all(b"__TELNET_DONE__0\r\n# ").unwrap();
            }
            assert_eq!(read_line(&mut stream, &mut pending), "exit");
        });

        let result = delete_files("127.0.0.1", address.port(), "root", "", &paths, 3000).unwrap();
        assert!(result.success);
        assert_eq!(result.files.len(), 2);
        assert!(result.files.iter().all(|file| file.success));
        assert_eq!(result.files[0].exit_code, Some(0));
        server.join().unwrap();
    }
}
