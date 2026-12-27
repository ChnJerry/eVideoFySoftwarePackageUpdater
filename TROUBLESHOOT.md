# 推包后没触发升级：定位结论与触发方法（补充 remoteupdatecenter / remoteautoupdate 分析）


## 0. 2026-12-15 16:03 的 `ResolveUdpPackage 失败，message错误`

这次文件已经推到 `/evideoktv/download/upk/fyresupdate_x50_liangfanV1.4_r1096_201808131010.upr_remote`
（TCP 收到、md5 校验通过、回 right），但远程升级服务报：

```
[远程升级服务] [错误] ResolveUdpPackage 失败 , message错误
```

原因是 **FG62 的 UDP 报文外面还有一层协议头**，裸 XML 过不了校验。真实发送方
`KMCommunicateObject::SendUDPToFYServerRemoteUpdatePort` → `KMProtocolObject::SendUDPToAClientEX`
→ `KMProtocolObject::AddHeadToPackage`（0x50044c）在 XML 前加了 8 字节头：

```
"KM"                          2 字节
u32 负载长度, 小端              4 字节
0x01 0x00                     2 字节  (SendUDPToAClientEX 的 char 参数)
负载 = XML.toAscii()           变长
```

接收端 `KMProtocolObject::IsCommPackageValid`（0x500758）只做一件事：数据长度 >1 且前两字节等于 `"KM"`，
然后 `remove(0, 8)`，把剩余字节当 XML 解析。裸 XML 的前两字节是 `<?`，所以返回 false，
上层就打印 `ResolveUdpPackage 失败，message错误`。

**桌面工具和 Python 脚本已改为自动加 KM 头**（`vod_upgrade::frame_km` / `fg62_trigger.wrap_km`），
重新构建后直接再试即可。如果要在设备上手动发，必须发带头的帧，不要直接 `nc` 裸 XML：

```bash
python3 - <<'PY'
import socket
xml = open('/tmp/fg62.xml','rb').read()
frame = b'KM' + len(xml).to_bytes(4,'little') + b'\x01\x00' + xml
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.sendto(frame, ('127.0.0.1', 6402))
PY
```

修好协议头之后，远程升级服务会继续走拷贝/校验并启动 remoteupdatecenter。
2026-12-15 16:28 的测试（gateway-2.log，taskid 323300）已经把整个流程走通并自动重启：同一个 X50 包改名为 `.upr_remote` 后，
升级中心正常识别并完成升级。可见对这类资源包，实际起作用的门槛是文件名后缀；`IsRightHardwareVersion` 等机型校验并没有拦住它。
仍建议尽量使用与机型匹配的升级包。

## 1. 三个程序各自是谁（已核对字符串与符号）

| 程序 | 身份 | 依据 |
|---|---|---|
| `tcptransservice` | TCP 传输服务 | TCP 8098 收文件，回 right/wrong |
| `remoteupdatecenter` | **远程升级中心**（日志里的 `[远程升级中心]`） | 进程名 `remoteupdatecenter`，标题“远程升级中心”，showEvent 日志 `Start running the Remote Upgrade Center`；扫描升级包并解压、比对版本、重启 |
| `remoteautoupdate` | “远程自动升级”/“Automatic upgrade tool”，另一个带界面的自动升级工具 | 标题 `Automatic upgrade tool` / `Fengyun remote automatic upgrade program`；内部有 UpdateWindow、备份/升级/发送 FG64 结果逻辑；**没有** FG62/6402 接收逻辑 |
| `remoteupdateservice`（日志里 `[远程升级服务]`） | FG62 接收、拷贝、拉起远程升级中心的服务 | 日志 `接收FG62`、`准备启动远程升级中心`；其程序文件尚需从设备获取（本次两个文件不是它） |

也就是说：**`remoteupdatecenter` 确实是日志里的“远程升级中心”，`remoteautoupdate` 不是日志里的“远程升级服务”**。
FG62 接收那一层的绑定地址（6402 是否只监听 127.0.0.1）要拿到 `/evideoktv/bin/servicemanager/remoteupdateservice` 才能最终确认；
你这次没升级的直接原因，已经在 `remoteupdatecenter` 里找到了硬证据。

## 2. 远程升级中心的硬编码规则（这次没升级的直接原因）

### 2.1 只扫描固定目录和固定后缀

`UpdateWindow::CheckHasUpdatePack`（地址 0x42af20）逻辑：

1. 枚举 `/evideoktv/bin/remoteupdate/temp/` 下的**子目录**（真实流程是 `temp/<taskid>/`）；
2. 在每个子目录里按文件名通配符找文件，只有这三种能被识别：

```
*.upk_EVS8500
*.upr_remote
*.plugin_EVS8500
```

3. 找不到就打印：`No locally available remote upgrade package found, can not continue to upgrade`
   然后 3 秒后关闭（不会出现升级中心后续日志）。

### 2.2 为什么你推的包不会被识别

你推的是：

```
fyresupdate_x50_liangfanV1.4_r1096_201808131010.upr
```

后缀是 `.upr`，**不匹配** `*.upk_EVS8500`、`*.upr_remote`、`*.plugin_EVS8500` 中任何一个。
即使 FG62 已到达、远程升级服务也把它拷进了 `temp/<taskid>/`，升级中心扫描时也找不到它，于是直接退出 → 看起来就是“没有触发升级”。

代码里确实有 `IsRightHardwareVersion` / `JudgeAppUpdatePackIsLegal` / `CheckUpdatePackVersion`
（0x4264a0 / 0x426b68 / 0x422280，含硬编码 `EVS8500`、`upk_`、`fyappupdatepackage` 等），
但 16:28 实测把同一个 X50 施工资源包改名为 `.upr_remote` 后升级中心接受了它并完成升级，
说明这些内容校验对当前这种资源包并未形成阻碍；这次卡住的点就是 `.upr` 后缀不匹配扫描规则。

### 2.3 升级中心完整的执行链

```
remoteupdateservice 收到 FG62
  → 拷贝/下载到 /evideoktv/bin/remoteupdate/temp/<taskid>/<name>
  → 校验 md5
  → 启动 remoteupdatecenter（"准备启动远程升级中心... 当前运行远程升级中心成功..."）
remoteupdatecenter::showEvent        → 日志 "开始运行远程升级中心"
  → TestUDiskWhenStart()            → CheckHasUpdatePack() 扫描 temp/<子目录>/ 三个后缀
      · 没有命中：日志 "No locally available..."，3 秒后 close()
      · 命中：QTimer 500ms → slotTestUDisk()
  → 检查磁盘空间、解压、读 update.ini、机型/版本校验
  → 备份、拷贝升级内容、设置重启环境变量、重启
```

所以“包放哪里”这件事是两部分：

- 你推到 `/evideoktv/download/upk/` 没问题（FG62 的 url 原样指定本地路径，remoteupdateservice 会自己拷到 `temp/<taskid>/`）；
- 但最终升级中心**只认 `temp/<子目录>/` 下、后缀为 `*.upk_EVS8500` / `*.upr_remote` / `*.plugin_EVS8500` 的文件**。
  直接推包时文件名也必须保持这些后缀，`name`/`url` 的 basename 与 FG62 中的 `name` 一致。

## 3. 现在应该怎么触发升级

### 3.1 准备正确的包

- 网关应用升级：`fyappupdate_*_V*.upk_EVS8500`（例如 15:22 用的那个）
- 网关资源升级：文件名必须以 `.upr_remote` 结尾（例如从 `fyresupdate_202408091747_EVS8500_update.upr_remote.zip`
  里对应的资源包内容，命名成 `*.upr_remote`；注意别把 `.zip` 当包名）
- 插件升级：`*.plugin_EVS8500`

X50 的 `fyresupdate_*_V*.upr` 改名为 `.upr_remote` 后，本次（16:28，taskid 323300）实测可以完成升级；
仍建议优先使用与机型匹配的包。

### 3.2 推包 + 触发（桌面工具）

- 左栏“本地升级包”选择正确的包；保存路径默认 `/evideoktv/download/upk/<同名>`
- “目标版本号”建议填包内 `update.ini` 的 `[system] version`（拿不准时看 15:22 对应任务里云端的 updateversion；桌面工具默认的 V13.4.14 只是占位）
- 点“推送并升级”：
  1. TCP 8098 推包，服务端回 `right`
  2. 向设备 UDP 6402 发 FG62，url=`http://<设备IP>:9166/evideoktv/download/upk/<包名>`
  3. 桌面端监听回包端口（默认 9936），收 remoteupdateservice 回的 FG63（“已接收”/“推送完毕”/失败）
- 升级中心真正启动后，设备 `gateway.log` 会依次出现：

```
[远程升级服务] [接收FG62] 任务来自：1，返回端口：9936
[远程升级服务] 本地新增一次远程升级任务...
[远程升级服务] 获取到的url是 http://...
[远程升级服务] 本地文件...已存在，直接拷贝替代下载
[远程升级服务] 本地文件...拷贝到/evideoktv/bin/remoteupdate/temp/<taskid>/<name>成功
[远程升级服务] 文件MD5校验通过...
[远程升级服务] 本次升级包下载完成，即将进行实质升级过程...
[远程升级服务] 准备启动远程升级中心...
[远程升级中心] 开始运行远程升级中心
[远程升级中心] 本地发现可用升级包，准备升级...
[远程升级中心] 发现 1 个可用升级包,正在检测升级准备信息...
[远程升级中心] 升级包信息: 文件=..., 大小=...字节
[远程升级中心] 解压成功, 文件=...
[远程升级中心] 正在比对升级包...版本信息...
[远程升级中心] 当前系统即将自动重启，完成本次升级任务...
```

如果只看到“开始运行远程升级中心”马上又没下文，重点看有没有
`No locally available remote upgrade package found`（文件名后缀/目录不对）
或 `The current upgrade package %1 is in %2 and can not be upgraded to the front cloud system %3`（机型/格式不对）
或 `系统版本已经不低于升级包版本`（版本比较不过）。

### 3.3 备选：绕过 FG62 直接验证升级中心

如果能 SSH 到设备：

```bash
# 1) 找升级中心程序实际路径
find /evideoktv/bin -maxdepth 3 -name 'remoteupdatecenter*' -o -name 'remoteupdateservice*'

# 2) 把正确后缀的包放到 temp 的子目录里（真机正常由 remoteupdateservice 做这步）
mkdir -p /evideoktv/bin/remoteupdate/temp/990001
cp /evideoktv/download/upk/<正确包名>.upk_EVS8500 /evideoktv/bin/remoteupdate/temp/990001/

# 3) 启动升级中心（可能需要 DISPLAY，按设备实际环境）
<remoteupdatecenter 路径>
```

这一步只用于验证“包 + 升级中心”是否跑通；正式流程还是走 FG62，让 remoteupdateservice 负责拷贝和拉起升级中心。

### 3.4 仍要确认的 FG62 到达问题

“保活/ACK”检查仍适用：

```bash
grep -aE "接收FG62|远程升级服务|远程升级中心" /evideoktv/log/gateway.log | tail -40
ss -lunp 2>/dev/null | grep -E ':(6402|9925|9936)'
```

- 没有 `接收FG62`：6402 只监听回环或被防火墙拦；在设备本机发 FG62（按第 0 节的 KM 帧格式，用 Python 发到 `127.0.0.1:6402`）。
- 有 `接收FG62` 但到不了 `准备启动远程升级中心`：检查 url 路径/local 文件/md5。
- 到了 `远程升级中心` 但没重启：按第 2、3 节核对包名前缀后缀与 update.ini/机型/版本。

## 4. 桌面工具的更新

- 发送 FG62 时自动封装 `KM` + 负载长度(LE32) + `0x01 0x00` + XML，修复 `ResolveUdpPackage 失败，message错误`
- 触发前会检查文件名后缀（`.upk_EVS8500` / `.upr_remote` / `.plugin_EVS8500`），不符合会提示并拦截该操作
- `trigger_upgrade` 回包监听 FG63（默认 9936），日志显示原文与 errorcode
- 右侧“最近一次 FG62 XML”可复制
- 提示：工具显示“触发成功”表示 remoteupdateservice 已确认收到 FG62 并加入任务队列；
  是否真正重启由升级中心对包的校验结果决定

## 5. 关于 gateway-2.log 里三个 TCP 传输服务现象（2026-12-15 16:28 的日志）

### 5.1 每次连接都打印“旧数据库时间/新数据库时间”

`TcpServer::incomingConnection`（0x419f44）在每次 accept 后都会：

1. `getCurrentDBTime()` 读取数据库当前时间，与缓存的旧时间比较；
2. 用 debug 级别打印 `Old database time is %1, new database time is %2`（0x41a04c 处）；
3. 时间不同才调用 `getPathInfoList()` 重新计算路径，并打印
   `Finally, the calculated path information is:...` / `Refresh library path information again`；
   时间相同则沿用缓存（16:28:34 那次两条时间都是 15:16:48，所以没有出现刷新路径的日志）。

这是原服务用来判断“曲库路径是否变化、是否需要重建路径缓存”的机制，所有连接（包括官方 tcpclientservice）都会走。
对我们只是一条 debug 日志噪音，检查本身有意义且开销很小，属于正常步骤，可以忽略。

### 5.2 连接建立后服务器先发回所有曲库路径

`TcpThread::run`（0x414b7c）在 `setSocketDescriptor` 成功后、进 `receivePackage` 之前，会把
`TcpServer::incomingConnection` 算好的曲库路径列表 + 剩余空间（每行 `路径 + 数字`，见 0x414e88 的 `%1%2\n` 格式化）
通过 `SendDataToClientSocket`（0x414d6c）先发给客户端。官方 `tcpclientservice` 正是用这份列表选择目标曲库目录。

我们的桌面客户端只关心 `right`/`wrong`，收到这段“欢迎列表”后会直接丢弃（`try_read_reply`/`wait_reply` 只在缓冲里找
right/wrong），不影响后续发送文件头和收应答。这是协议原有行为，官方客户端也需要它，属于正常步骤。
日志里的 `送出去的消息为: /mnt/DISKA/PARTITION1/20325524 ...` 就是这份列表（数字是剩余空间），量比较大但无害。

### 5.3 TCP 传输服务每条日志都出现两次

这是 `tcptransservice` 原程序里的重复信号连接，不是重复调用/重复发文件。

- `MainService::BeginService`（0x414104）里，第一次在 0x414154 连接
  `TcpServer::emitPrintLog` → `MainService::slotPrintLog`。
- 之后创建 `DiskPathTcpServer` 放到 x25，0x414220 把 x25 存到 `[this+0x18]`；
  但 0x41420c 取 sender 时用的是 `ldr x0, [x19, #0x10]`（还是 TcpServer），随后 0x414224 又执行了一次
  `connect(x0, "2emitPrintLog(...)", this, "1slotPrintLog(...)")`。
- 也就是说 TcpServer 的 `emitPrintLog` 被连到了同一个槽两次；而 `TcpServer::incomingConnection` 在 0x41a148
  把 `TcpThread::emitPrintLog` 转发到了 TcpServer 的 `emitPrintLog`，所以 TcpServer 和 TcpThread 的日志都会打印两遍。
- 佐证：启动时在第二次连接之前打印的“启动TCP传输服务 / 开启TCP传输服务 / 开启磁盘路径信息TCP传输服务”只出现一次；
  连接建立后的日志（旧数据库时间、接收文件名、MD5通过、right、路径列表）全部成对出现。

我们客户端对每次推包只建立 1 条 TCP/8098 连接，发送 1 次头 + 1 次文件内容，只读取一次 right；服务端也只写一次文件。
两组重复行只是同一事件的消息被同一个槽处理了两遍。这是原二进制里的日志缺陷，功能上无害，无需修改。
如果以后想消掉，可以把 0x41420c 的 `ldr x0, [x19, #0x10]` 改成 `mov x0, x25` 后再连接并重新编译 tcptransservice。

