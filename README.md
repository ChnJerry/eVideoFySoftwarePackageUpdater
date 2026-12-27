# 锋云升级助手 (Tauri 2 + Vue 3 + Element Plus)

局域网给锋云 VOD 推升级包并触发升级的 Windows / macOS 桌面工具。
协议实现来自对 `tcptransservice`、`iotremoteupdateservice` 的逆向（见 `../vodrev/REPORT.md`）。

## 功能

- **仅推包**：经 TCP/8098 把本地升级包推到设备的任意绝对路径（服务端回 `right` 即 md5 校验通过）
- **仅触发升级**：向设备的 UDP/6402 发送 FG62 任务，让「远程升级服务」读取已存在的本地包
- **推送并升级**：以上两步串行执行，实时进度条 + 日志面板
- 自动生成任务号、自动填默认保存路径 `/evideoktv/download/upk/<文件名>`
- 高级选项：分块大小、块间隔、回包端口

## 环境要求

| 工具 | 版本 | 说明 |
|---|---|---|
| Node.js | 18+（推荐 20/22） | 构建前端 |
| Rust | 最新 stable | Tauri 2.13 依赖需要较新的 Rust，旧 rustc 会报 `edition2024 is required`；执行 `rustup update stable` |
| Windows | Windows 10/11 | 需 WebView2 运行时（Win11 自带，Win10 多数已装） |
| macOS | 11+ | 需 Xcode Command Line Tools（`xcode-select --install`） |

> 本项目在本机验证时，系统自带 rustc 1.82 过旧，已用本地 `RUSTUP_HOME=.rustup` 安装了 stable 1.100.1 完成构建。
> 你本机直接 `rustup update stable` 即可，`.cargo-home/`、`.rustup/`、`.npm-cache/` 是沙箱环境留下的缓存，可以删除。

## 开发 / 运行

```bash
npm install
npm run tauri dev        # 启动 Vite(1420) + Tauri 窗口
```

## 构建安装包

```bash
npm run tauri build
```

产物（按平台）：

- macOS：`src-tauri/target/release/bundle/macos/FengyunUpgrade.app`、`bundle/dmg/FengyunUpgrade_0.1.0_*.dmg`
- Windows：`src-tauri/target/release/bundle/msi/FengyunUpgrade_0.1.0_x64_en-US.msi`、`bundle/nsis/FengyunUpgrade_0.1.0_x64-setup.exe`

Tauri 的跨平台产物需各平台分别构建：Windows 包在 Windows 上构建，macOS 在 Mac 上构建；建议用 GitHub Actions 矩阵（`tauri-apps/tauri-action`）。

首次 release 构建注意签名：
- macOS 分发需 Developer ID 签名 + 公证（未签名只能本机运行）；
- Windows 建议代码签名证书，否则 SmartScreen 会提示。

## 界面字段说明

| 字段 | 默认 | 说明 |
|---|---|---|
| 设备 IP | 192.168.10.3 | VOD 服务器局域网 IP |
| TCP 文件服务端口 | 8098 | `tcptransservice` 接收端口 |
| UDP 升级服务端口 | 6402 | 远程升级服务「锋云服务器升级接口」 |
| 本地升级包 | — | 通过系统文件框选择 |
| 设备上的保存路径 | `/evideoktv/download/upk/<名>` | 避开 `/evideoktv/download/fire` 与 `/evideoktv/download/public/fire`（会被改写到曲库盘） |
| 任务号 | 自动 | FG62 的 `taskid` / `fileid`，决定落地目录 `temp/<taskid>/` |
| 目标版本号 | V13.4.14 | FG62 的 `updateversion` |
| 回包端口 | 9936 | FG62 的 `returnport`，桌面端绑定该端口只等待首条 FG63“已接收”回包（`errorcode=6`） |
| 等待 FG63 回包 | 600000ms | FG62 发出后等待首条已接收回包的时间（新版第二次 FG63 固定发往设备本机 127.0.0.1，工具收不到） |
| 等待推送应答 | 600000ms | TCP 8098 文件数据全部发送完后，等待设备 MD5 校验并返回 right/wrong 的时间；大包在设备上计算 MD5 可能较慢，与 ackWait 独立 |
| download.done 轮询 | 1000ms / 600000ms | 通过 HTTP 9166 检查 `/bin/remoteupdate/temp/download.done` 的间隔 / 最长等待时长 |
| 分块大小 / 块间隔 | 65536 / 10ms | 头块一次发完，文件体分块发送（服务端 readyRead 逐次消费，块间隔太小可能丢最后一包） |

> 升级包必须与设备型号匹配：EVS8500 的应用包是 `…upk_EVS8500`，资源包是 `…upr_remote`；
> X50 的 `fyresupdate_*.upr` 这类施工资源包不适用于 EVS8500 网关，升级中心会比版本/机型时跳过。
> 遇到「收到包但没升级」请看 [TROUBLESHOOT.md](./TROUBLESHOOT.md)。

### 下载完成判定（download.done）

设备当前的新版 `remoteupdateservice`（2026-09-16）把第二次 FG63 固定发往 `127.0.0.1`，
工具电脑收不到；`serverlist.txt` 的网关 IP 已不再影响它。因此工具改为：

1. 工具通过 UDP 6402 发送 FG62 后，只等待第一条 FG63（`errorcode=6`，设备已接收任务）；
2. 发送 FG62 前，先通过 HTTP 9166 `HEAD /bin/remoteupdate/temp/download.done`
   记录各服务器已有旧标记的 `Last-Modified` 时间戳；
3. 发送 FG62 后，后端平均每 1000ms（默认最长 600000ms）用 HTTP HEAD 轮询该地址；
   只有当某台服务器出现 `download.done` 且其 `Last-Modified` **严格晚于**发送前的
   旧标记时间戳（或发送前文件不存在、现在返回 200）时，才判该服务器下载完成；
4. 所有服务器都出现新的 `download.done` 后，工具才显示“升级完成”。

HTTP 9166 的文档根是 `/evideoktv`，所以 URL 路径不包含 `/evideoktv` 前缀：

```text
http://<服务器IP>:9166/bin/remoteupdate/temp/download.done
```

设备生成该标记时执行 `touch /evideoktv/bin/remoteupdate/temp/download.done`，
该文件是 0 字节占位文件，用 HEAD 状态码 200 和 `Last-Modified` 判定即可。
旧的 `serverlist.txt` 改写后端（`prepare_gateway_serverlist` / `serverlist.rs`）
已删除。

## 排查参考

见 [TROUBLESHOOT.md](./TROUBLESHOOT.md)：TCP 8098 成功 ≠ 触发成功；用 `grep '接收FG62' /evideoktv/log/gateway.log`、
`ss -lunp | grep 6402` 定位 FG62 是否到达、6402 是否只监听 127.0.0.1，以及在设备上本机发送 FG62 的方法。

## 目录结构

```
vod-upgrade/
├── index.html
├── package.json
├── vite.config.js
├── src/
│   ├── main.js          # Vue3 + Element Plus(zh-cn)
│   ├── style.css
│   └── App.vue          # 表单、进度条、日志
└── src-tauri/
    ├── Cargo.toml       # tauri 2 / tauri-plugin-dialog / md-5
    ├── tauri.conf.json
    ├── capabilities/default.json
    ├── icons/
    └── src/
        ├── main.rs
        ├── lib.rs       # #[tauri::command] push_package / trigger_upgrade
        └── vod_upgrade.rs   # 协议实现: Qt4 QString 帧、TCP 8098、FG62 XML、UDP 6402
```

## 后端命令

- `push_package { host, port, file, remote, chunk?, delayMs?, replyTimeoutMs? } -> "right" | "wrong"`
- `push_packages_concurrent { targets[], file, chunk?, delayMs?, replyTimeoutMs? } -> [{ host, ok, reply }]`
- `check_download_done { hosts[], httpPort?, timeoutMs? } -> [{ host, exists, last_modified, error }]`
  （通过 HTTP 9166 HEAD 检查设备 `/bin/remoteupdate/temp/download.done` 是否已存在）
- `wait_download_done { hosts[], httpPort?, pollMs?, timeoutMs?, notBeforeMs? } -> [{ host, exists, last_modified, error }]`
  （并发轮询每台设备的 download.done，支持以旧标记 Last-Modified 为基线）
- `trigger_upgrade { host, port, file, remote, taskid, version, returnport?, ackWaitMs?, autoUpdate?, waitForSecondAck? } -> { sent, xml, acks[], listened, listen_error }`
  （`acks` 为收到的 FG63 回包，含 `from` 与 `message` 原文）
  - 实际发送的 UDP 帧格式为 `"KM" + u32小端(负载长度) + 0x01 0x00 + FG62 XML`（KMProtocolObject 协议头）
- 事件 `push-progress`：`{ stage, sent, total, percent }`
- 事件 `fg63-ack`：`{ host, ack: { from, message, stage } }`（收到每条 FG63 立即发出）

前端 `invoke('push_package', { ..., delayMs })`：Tauri 2 默认把 JS 的 camelCase 参数映射到 Rust 的 snake_case（`delay_ms`），其余单字段名保持一致。

## 已验证

- `cargo check`、`cargo test --lib`（2 个帧格式单测）通过，Tauri 2.13.1
- `npm run build`、`npm run dev` 通过（Vite 5 + Vue 3.5 + Element Plus 2.x）
- `npm run tauri build`（macOS `.app`）构建成功
- 协议 Rust 实现在 `../vodrev/rustcheck` 曾对 Python mock 接收端实测：正常推送 `right`、目标已存在 `right`、md5 一致、黑名单拦截、md5 校验结果一致

未在本机验证：真实设备联调、Windows 构建（本机无 Windows 构建环境）。
