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
| 回包端口 | 9936 | FG62 的 `returnport`，桌面端会绑定该端口监听 FG63 回包（"已接收/推送完毕/失败"） |
| 等待 FG63 回包 | 6000ms | 收不到回包会给出警告与排查提示 |
| 分块大小 / 块间隔 | 65536 / 10ms | 头块一次发完，文件体分块发送（服务端 readyRead 逐次消费，块间隔太小可能丢最后一包） |

> 升级包必须与设备型号匹配：EVS8500 的应用包是 `…upk_EVS8500`，资源包是 `…upr_remote`；
> X50 的 `fyresupdate_*.upr` 这类施工资源包不适用于 EVS8500 网关，升级中心会比版本/机型时跳过。
> 遇到「收到包但没升级」请看 [TROUBLESHOOT.md](./TROUBLESHOOT.md)。

### 第二次 FG63 回包

新版远程升级服务发送下载完成的 FG63 时，会读取
`/evideoktv/bin/servicemanager/serverdata/serverlist.txt` 中最后一个字段为 `5`
的网关记录，并使用该记录第 2 列的 IP。网关记录不一定排在第 2 行，多服务器时
会逐行按行尾 `||5` 识别。工具在推送升级包前会自动并发执行：

1. 通过设备 HTTP 9166 下载每台服务器的 `serverlist.txt`；
2. 仅把最后一个字段为 `5` 的记录的第 2 列 IP 改为本机对应网卡 IP，其余字段和换行保持不变；
3. 通过 TCP 8098 文件服务回传替换，等待服务端 `right` 确认。

任一服务器修改失败时会在推送前中止升级。该流程不中断、不重启远程升级服务，
因此第二回包遵循新地址；升级完成后设备重启会重新生成该文件。
FG63 回包通过 `fg63-ack` 事件逐条实时推送到前端，收到两条（已接收 + 下载完成）
后才判定本次升级完成。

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

- `push_package { host, port, file, remote, chunk?, delayMs? } -> "right" | "wrong"`
- `prepare_gateway_serverlist { hosts[], httpPort?, tcpPort?, localIp?, chunk?, delayMs?, timeoutMs? } -> [{ host, ok, local_ip, matched_records, changed_records, original_ips, reply, error }]`
  （推送升级包前下载并替换各服务器的网关配置）
- `trigger_upgrade { host, port, file, remote, taskid, version, returnport?, ackWaitMs? } -> { sent, xml, acks[], listened, listen_error }`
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
