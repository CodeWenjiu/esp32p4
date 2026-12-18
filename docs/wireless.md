# 无线模块参考

本文补充 [README](../README.md)。所有会烧录或复位设备的命令都须先确认芯片 revision ≥ v3.0、备份原固件和数据，并使用可信的 `UART-DEBUG` 串口。

## 硬件事实与来源

- BSP 的 `WirelessPins` 保留 SDMMC Slot 1：D0–D3（GPIO14–17）、CLK（GPIO18）、CMD（GPIO19）和复位（GPIO54）；TF 卡使用 Slot 0，两者共享 SDHOST，不可同时独占。默认固件不操作无线芯片。
- GPIO54 的复位极性和保持时间未确认，**不要主动驱动**。参考 [D40N 平台复位](https://github.com/OpenSiFli/SiFli-SDK/blob/538c8074d9b43bbb7e823709251beab28a7e9145/customer/peripherals/wifi/aic8800d40-n/platform/hal/plat_port.c#L316-L343)通过电源脚复位整芯片；[板商资料](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/p4_wireless/README.md#L206-L214)未给出 GPIO54 的极性和时序。
- 不写 eFuse。无线 MAC 全零时，BSP 只读 P4 出厂 MAC 并设置本地管理位，在 `MM_ADD_IF` 时传给模组。禁止写入 `BLOCK_KEY5`。
- [厂商无线组件](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)依赖 ESP-IDF、FreeRTOS 和 lwIP；本项目独立实现部分 D80N 协议，不链接厂商预编译库，不从厂商主机库提取固件，也不提供 BLE。板级引脚和原理图见 [SmartArduino/ESPP4-A](https://github.com/SmartArduino/ESPP4-A)。
- 参考 OpenSiFli 的 [`sdio_port.c`](https://github.com/OpenSiFli/SiFli-SDK/blob/HEAD/customer/peripherals/wifi/aic8800d40-n/platform/hal/sdio_port.c)、[`sdio_def.h`](https://github.com/OpenSiFli/SiFli-SDK/blob/HEAD/customer/peripherals/wifi/aic8800d40-n/lib/include/drv_api/inc/sdio_def.h)、[D80N 配置](https://github.com/OpenSiFli/SiFli-SDK/blob/d9438560da6ddd3d750e907bf7a6a7cd19cbff2f/customer/peripherals/wifi/aic8800d40-n/platform/fmac/aic_chip_desc_port.c#L108-L122)和[数据流控逻辑](https://github.com/radxa-pkg/aic8800/blob/d0b8883ce132d1d80b81ba1677a62ddf1f1d2cd9/src/SDIO/driver_fw/driver/aic8800/aic8800_fdrv/aicwf_sdio.c#L355-L381)：D40LN 使用 D80N 的 SDIO 初始化路径。


## 固件来源与获取

D80N U02C 固件（`g06c0dce`）来自 [linux-firmware 提交 `9aaaf33a`](https://gitlab.com/kernel-firmware/linux-firmware/-/commit/9aaaf33adb15bf379f002eaf748fefc5cb67ef61)，文件清单见 [WHENCE](https://gitlab.com/kernel-firmware/linux-firmware/-/blob/9aaaf33adb15bf379f002eaf748fefc5cb67ef61/WHENCE)。四段文件名为 `fmacfw_<component>_8800d80n_u02c.bin`，依次为 `cinit`、`patch`、`patch_tbl`、`calib`。`aic8800_boot` 用 `wireless::include_u02c!()` 在编译时嵌入原始文件，进入执行器前仍校验各段长度、整套 SHA-256 和补丁表。

Copyright (C) 2020 AIC semiconductor. [许可](https://gitlab.com/kernel-firmware/linux-firmware/-/blob/9aaaf33adb15bf379f002eaf748fefc5cb67ef61/LICENSES/LICENSE.aic)禁止修改固件。**再分发固件或含固件的应用镜像时，必须附带完整的 `LICENSE.aic`，不能只提供符号链接。**

[D-Robotics x5-kernel SDIO BSP](https://github.com/D-Robotics/x5-kernel/tree/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp) 的 `aicsdio.c` 将 D40LN 映射到 D80N；版本选择和易失加载协议参考 `aic8800d80n_compat.c` 与 `aic_bsp_driver.c`。不请求蓝牙、RF 测试、GPIO 唤醒或非易失配置。

### Nix 与离线使用

[`flake.nix`](../flake.nix) 固定上游版本和每个文件的 SHA-256。首次进入 `nix develop` 需联网获取四段固件与许可，缓存仍在时可用 `nix develop --offline`。重新进入已有开发环境以加载 `AIC8800_FIRMWARE_DIR`。单独获取资源可运行 `nix build .#aic8800-firmware`，`result` 指向 Nix store，发布时用 `cp -L result/LICENSE.aic <发布目录>/` 复制许可。

### 非 Nix 构建

非 Nix 环境下，将 `AIC8800_FIRMWARE_DIR` 设为绝对目录，目录内须包含上游原始文件名（四段 `fmacfw_<component>_8800d80n_u02c.bin` 和 `LICENSE.aic`）。只有 `aic8800_boot` 示例和 `wireless` 的 `boot` 集成测试要求该目录，其他程序不强制。Cargo 构建脚本不会下载固件。

## 枚举与身份确认

在确认版本和备份后运行（均会构建、烧录并监视，可选毫秒数和期望串；只编译用 `just build sdio` 或 `just build aic`）：

```sh
just run sdio
just run aic
```

单独监视时运行 `just monitor sdio` 或 `just monitor aic`，默认 15000 ms；`monitor`、`wifi`、`net`、`lan` 和 `reset-sdio` 都使用已有匹配 ELF，不构建固件。串口自动选择，必要时设置 `ESPFLASH_PORT=/dev/ttyUSB0`；`just profile=release ...` 选择 release 构建。示例调用 `espp4_a::sdio::probe` 或驱动时才初始化 SDMMC，`esp-hal/unstable` 仅提供 SDMMC API。

### `sdio_probe`：只读枚举

`crates/espp4-a/src/sdio.rs` 按[厂商 Slot 1 接线](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)配置四根数据线，在 400 kHz、1 位模式发初始化时钟。`wireless::sdio::probe` 用 CMD0、CMD5、CMD3、CMD7 完成空闲、3.3 V 协商、取相对地址和选卡，再用 CMD52 只读 Function 0；不切高速或四位，不加载固件。探测一次后仍监听 BOOT。

查看 `SDIO:` 行：`OCR`、`RCA`、`functions` 反映枚举，`manufacturer`/`product` 是设备上报的十六进制 ID（不一定唯一确定型号），`no MANFID` 表示公共 CIS 无该元组。典型读数 `OCR=0x90ffff00`、`RCA=0x7217`（不固定）、`functions=1`，公共 CIS ID `0xc8a1:0x9085`。`Cmd5` 超时先彻底断电重试；超时不能证明没有无线芯片。

### `aic8800_probe`：异步配置 Function 1、状态采样与身份查询

`aic8800_probe` 和 `aic8800_boot` 通过 [`firmware::runtime::run`](../crates/p4-runtime/src/lib.rs) 启动任务，并用 `TIMG0` 的两个通道做延时和总线超时控制。先读标准 CCCR 和公共 CIS FUNCE，以 1 位 400 kHz 开始，再按卡能力尝试 4 位 400 kHz 及 10/20 MHz。只有 `aic8800_probe` 继续测试 40 MHz；`aic8800_boot` 正常启动上限为 20 MHz，显式 F1 恢复固定 1 位 400 kHz。后两者在热启动时若卡保留了高速选择，先清除并回读确认。每档做 3 轮只读校验：F0 CMD53 字节模式按 `max_block` 分段读取 FUNCE 前 4 个数据字节，与 CMD52 结果逐字节比对。元组缺失、过短、子类型错误或 `max_block=0` 时停止；低速卡或无效速率不提频；40 MHz 需支持高速且 EHS 回读成功，首次失败即停止。保留 `F1 ready, block_size=512` 日志。

P4 复位不保证无线芯片复位。仅在首次 `CMD5(0)` 超时时，驱动用 CMD52 只读核对 D40LN 身份、F1 使能及就绪位和 512 字节块长，全部匹配才恢复已有会话，不假定 OCR 或 RCA。`resumed D40LN via CMD52` 表示成功。`sdio_probe` 流程不变。

F0 FUNCE 的 `max_block` 和速率由 F0 CIS 定义，与 F1 的 512 字节块长无关；`SMB=true` 仅表示支持块模式，F1 的 512 字节块传输由 `aic8800_probe` 的显式身份查询验证。

链路后 `Aic8800::read_status()` 用 3 次 CMD52 只读采样 F1 V3 寄存器：中断挂起 `0x01`、Q1 流控 `0x03`、综合中断状态 `0x04`。`data_credits` 用完整 Q1 计数扣除 2 个保留缓冲区（最低 0），不是 SDIO 块数，也不适用于控制消息；按 D80N 配置和数据流控逻辑得出。读数不代表无线固件已启动。状态采样阶段不写私有寄存器、不清中断、不访问 FIFO、不加载固件、不联网。`--expect 'AIC: V3 status'` 仍在状态行自动成功退出，不会触发后续身份查询：

```sh
just run aic 3000 'AIC: V3 status'
```

**可选 ROM 查询**：仅当链路支持多块传输且 F1 空闲（`Q1=0`、`misc=0`、`pending & 0x11 == 0x10`）时，示例才提示按 BOOT。若已按住，先松开再按一次。`Aic8800::identify()` 重新检查状态后配置易失的 V3 传输模式，通过 FIFO 查询两个标识字。该调用消耗当前会话，不加载固件。选择固件须核对两个标识字，不能只看 CIS。为按键留出时间：

```sh
just run aic 15000 'AIC: identity chip_word='
```

## 加载固件、扫描与联网

### 启动示例

```sh
just build wifi
# 下条命令会烧录应用；确认芯片版本、完成备份后再执行
just run wifi 16000
```

冷启动时，驱动通过 CMD53 按 CINIT → PATCH → PATCH_TBL → CALIB → START 顺序将固件加载到无线芯片易失存储。每次请求都等待确认，超时即停止。

P4 复位不等于模组掉电。热恢复确认 D40LN 身份和 F1 就绪后，若 R5 仍为 TRN，则通过标准 CCCR `IO_ABORT` 只中止 F1（不置整卡复位位）再验证链路；Q1 非零时唤醒无线芯片并排空旧会话 RX 队列，间隔 1 ms 连续两次空队列后才发 `MM_VERSION` 验证 FullMAC。第 17 次仍非空则以 `RxNotIdle` 停止，不回退到 ROM 上传。`stale_rx` 和 `stale_bytes` 只统计发出首次请求前丢弃的完整传输次数与字节数。

两次空队列不表示旧连接已断开。热接管期间，上一会话的数据帧仍可能与管理确认共用一个聚合，或独立到达。驱动解析并跳过这些数据帧，不把它们当作确认，也不延长轮询预算。仍严格检查帧边界、确认 ID 和长度；只有 `MM_RESET` 确认且复查版本成功后，才能创建新的 STA 会话。冷启动不走这个丢弃路径。

`boot=None` 表示复用运行中的 FullMAC，不表示保留原 Wi-Fi 连接；`VersionTimeout` 表示 FullMAC 未确认版本查询，异常处理见[排查速查](#排查速查)。冷启动错过日志时用匹配 ELF 仅监视并短按 BOOT 重报结果：

```sh
just monitor wifi
```

默认 15000 ms，底层调用 `cargo p4flash monitor <匹配 ELF> --capture-ms=15000`，串口自动选择或通过 `ESPFLASH_PORT` 指定。

### 扫描与开放测试 AP

默认请求 2.4 GHz 信道 1–11 的被动扫描（`CHAN_NO_IR`），只输出数量，不关联。仅对授权的隔离开放测试 AP，可在构建时同时设置 `ESPP4_TEST_OPEN_SSID` 和 `ESPP4_TEST_OPEN_BSSID`（六组冒号分隔十六进制字节）；两者会嵌入 ELF，是公开标识，**不要填密码**。精确匹配后须在提示后短按 BOOT 才请求关联；该路径占用 RNG 和 ADC1 获取 IP 栈随机种子。开放网络无身份认证或链路加密，BSSID 匹配不能防冒充；仅在符合当地无线电要求的测试环境使用。

### WPA2-PSK/CCMP 配网（实验性）

先用 `just flash wifi` 烧录 `aic8800_boot`，再运行 `just wifi '你的网络名称'`（默认 30000 ms；底层 `cargo p4flash probe <匹配 ELF> --wifi-ssid=… --capture-ms=30000` 会复位 P4、不写 Flash；密码在本机终端隐藏输入，不经参数、环境变量或编译传入）：

```sh
just wifi '你的网络名称'
```

主机按 SSID（1–32 字节）和口令（8–63 字节）用 PBKDF2-HMAC-SHA1 派生 PMK。核对芯片、分区表、应用 MD5 并收到固件的配网就绪 `defmt` 帧后，才把 SSID 和 PMK 发到 UART0。**PMK 与密码同样敏感，串口没有加密，仅用于可信主机、板卡、引导程序和物理连线。** MD5 只检查镜像一致性，不能认证设备；凭据不写入 Flash，复位后需重新配网。普通 `monitor` 只读。

启动时约有 2 秒配网窗口。收到有效配置后只选同名且支持 WPA2-PSK/CCMP 的最强 AP，使用硬件随机 SNonce，不降级到开放网络。仅支持初始四次握手，不支持 WPA3、强制 PMF、TKIP 或密钥轮换；收到受保护的重新协商请求会结束当前会话，不能复用旧密钥。`SCANU_RESULT_IND`（`0x1004`）在关联期间也可能到达，只有扫描阶段用它选 AP。关联后认证失败时，除已断开或传输失败外，驱动尝试一次 `SM_DISCONNECT_REQ` 并保留原始错误。

U02C 的 `MM_KEY_ADD_CFM`（`0x0025`）参数为 2 字节（状态、硬件密钥索引），不含 C 结构末尾填充。

开放 AP 关联成功，或 WPA2 完成握手、安装 TK/GTK 且控制端口打开后才启动 DHCPv4。`network::State::Online` 仅表示已有 IPv4 地址，不代表可访问外网；普通配网不主动访问公网或开启应用服务。只有显式 `--net-check` 才启用下述短时 42424 端口；只有显式 `--self-check` 才主动访问命令行指定的目标，且不开放 42424。同一时间仅支持一个 STA 会话、20 MHz 非 HT、单个未分片 MSDU，不支持 A-MSDU 或漫游。

### 板端自检（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 运行（`just net` 默认 HTTP 目标 `example.com`、NTP 目标 `time.cloudflare.com`、90000 ms；底层为 `cargo p4flash probe <匹配 ELF> --wifi-ssid=… --capture-ms=… --self-check --http-host=… --ntp-host=…`）。`probe` 会复位板卡，密码仍在主机终端隐藏输入。

```sh
just net '你的网络名称'
just net '你的网络名称' example.org time.cloudflare.com 120000
```

- 主机先发 73 字节 `P4S` v1 配网帧（由普通 WPA2 配网帧派生，含 SSID/PMK，信任边界同配网 UART）。板端发出 `SELF: targets ready v1` 后，主机再经同一可信串口发 73 字节 `P4T` v1 帧，只携带两个 DNS 域名（不含凭据）。域名须为含点的 ASCII 名称、各自 1–32 字节，不带协议、路径、端口或 IP 字面量；`--http-host`、`--ntp-host` 只能与 `--self-check` 同用。
- 板端通过 DHCP 取得配置后检查网关解析、ICMP、两次 DNS A（HTTP 与 NTP 目标）、HTTP HEAD（TCP 80，接受 2xx/3xx）和 NTP（UDP 123）。网关不回答 ICMP 时仍继续后续检查，但整次自检最终失败。
- 只有串口收到 `SELF: PASS` 时主机才判定成功；超时、固件报错或未收到该行均非零退出。`--self-check` 仅可与 `probe` 的 `--wifi-ssid`、`--capture-ms` 同用，并与 `--expect`、`--net-check`、`--reset-sdio` 互斥。
- 自检会按指定目标发起 DNS、明文 HTTP HEAD 和 NTP 请求，并向 DHCP 网关发起 ICMP；主机只使用串口，不调用 `ip`/`ping`。仅在确需验证外网连通性时显式启用，普通 `just wifi` 不访问这些目标。

### 局域网检查（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 在 Linux 上运行（`just lan` 默认 5 轮、45000 ms，底层给 `probe` 传入 `--wifi-ssid`、`--capture-ms` 和 `--net-check`）。`probe` 会复位板卡，密码在主机终端隐藏输入；主机仅在串口发送含 SSID/PMK 的 `P4N` 配网帧，局域网探测走主机网络接口。

```sh
just lan '你的网络名称' 5
just lan '你的网络名称' 5 45000
```

- `--net-check` 保持原用法，取值 1–30 轮，仅运行一个会话，不自动重连；只能与 `probe` 的 `--wifi-ssid`、`--capture-ms` 同用，并与 `--expect`、`--self-check` 互斥。主机依赖系统的 `ip`（iproute2）和 `ping`（iputils）。
- 只有显式传入此模式（`P4N` v1 配网标签）时，固件才启用短时 UDP/TCP 42424 端口，DHCP 后最长 60 秒；地址变化或断线即停止，主机提前退出不保证端口立即关闭。**仅用于受信测试网络。**
- 主机从解码的 `NET: ready` 行取得板卡 IP/MAC，只对直连的 RFC1918 地址操作：`ping` 触发邻居解析后核对 Linux 邻居表的 MAC（可能命中缓存，不证明每轮发生新 ARP），并验证带公开随机标记与轮号的定长 UDP/TCP 响应（标记仅用于排除无关回声服务，不认证来源）。邻居不匹配时跳过该轮 UDP/TCP。串口每秒报告 `NET: stats rx=… tx=… arp_rx=… arp_tx=… udp=… tcp=…`，后两项为板端累计排入发送队列的应答数。仅当主机每轮均通过且板端计数达到轮数时输出 `[net] PASS`；超时、固件报错或任一轮失败均非零退出。


### 断线恢复

串口下发的 SSID 和 PMK 仅在 RAM 中保留到示例停止重试或复位。未发现匹配 AP、收到断线或受保护换钥请求、连续 60 秒无 DHCP 地址、发送额度阻塞超过 1 秒时，依次等待 1、2、4、8、16 秒，最多重试 5 次；连续在线 60 秒后重置重试次数。每次重新接管 FullMAC、扫描、生成新 SNonce 与 IP 随机种子、完整认证并重建 IP 会话，不保留旧租约和待发帧。不对开放 AP 自动重连；认证校验失败、SDIO 传输错误、无法排空旧队列或管理重启失败时停止，不在未知 FIFO 位置重试。

IP 循环每 10 秒报告状态和本次会话累计 `rx`、`tx`、`arp_rx`、`arp_tx`。`rx` 是通过链路层过滤的以太网帧，`tx` 是已提交给模组的帧，不代表对端收到。

### 大块聚合读取与 CRC 排查

`aic8800_boot` 用一块按 64 字节缓存行对齐的 56 KiB 静态 DMA 缓冲接收 V3 块模式聚合（上限 112 × 512 字节），协议层直接借用缓冲。每次固定地址 CMD53 至多读取 16 块，整批成功后才解析。实板曾在 42 块聚合时出现 CRC / I/O 错误；另一次在 40 MHz 下收到 52 块（26 KiB），第二段 `offset_blocks=16, blocks=16` 报 `Crc`。F0 的短读取通过不能证明 F1 大块传输稳定。联网路径上限为 20 MHz，保留分段大小；该路径已通过[验证状态汇总](#验证状态汇总)的实板 `just net` 基线，但未覆盖更大聚合、长稳或重连。

注意 `AIC: SDIO` 的协商速率和失败前的 HAL 警告：`ResponseCrc`、`DataCrc`（含结束位错误）、`StartBitError` 都会映射为 `Crc`。`Drain` 表示在发送新版本请求前，清理旧会话时出错，`stale_rx` 和 `stale_bytes` 只计完整丢弃的聚合。读失败后 FIFO 位置不确定，不重试或续读该段。

## 显式 SDIO F1 恢复（实验性）

已部署匹配版本 `aic8800_boot` 且 D40LN 仍被选中时，在可信 UART 上执行一次：

```sh
just reset-sdio
```

默认 15000 ms，底层为 `cargo p4flash probe <匹配 ELF> --reset-sdio --capture-ms=15000`。该命令**会复位 P4 并中断当前连接**，不写 Flash、不需密码，不能与 `--wifi-ssid`（含依赖它的 `--net-check`、`--self-check`）或 `--expect` 同用。核对应用 MD5 和配网就绪帧后单次发送独立复位指令；正常启动和自动重连不执行整卡 I/O 复位。成功后本次诊断结束，重新联网需另跑 `just wifi '你的网络名称'`。

- `Wi-Fi provisioning ready v1` 是串口握手就绪，不是已收到复位指令。固件在就绪前有限次排空残留输入并清除 UART 错误；就绪后若发生接收错误或只收到部分帧，报告错误和已接收字节数，不重发。只有 `AIC: explicit SDIO reset requested` 才表示已接受完整复位帧。
- 400 kHz 单线模式用 CMD52 核对 CIS、F1 就绪和块长；有未完成传输先中止 F1，仍处 TRN 则停止。参照[厂商驱动的 F1 停用和启用](https://github.com/radxa-pkg/aic8800/blob/d0b8883ce132d1d80b81ba1677a62ddf1f1d2cd9/src/SDIO/driver_fw/driver/aic8800/aic8800_fdrv/aicwf_sdio.c#L3226-L3335)，只切换 CCCR `IO_ENABLE` 的 F1 位，回读确认停用，再启用、等待就绪、恢复块长并验证 CMD53。保留卡选中状态，不置整卡 `RES`，不重新枚举，不保证无线 CPU 重启。
- `just reset-sdio` 不是整芯片复位。若只有热接管期间的旧数据帧插入，正常启动即可处理；若怀疑 F1 状态异常，可显式重启 F1。对持续不响应的无线 CPU，目前没有确认可用的板级复位时序，不能通过覆盖已有补丁或试探 GPIO54 代替断电。
- `SDIO F1 re-enabled` 不代表无线固件正常。只有排空旧队列、验证 `MM_VERSION`、完成 FullMAC 管理复位并再次得到有效版本后才打印 `AIC: SDIO recovery verified`，工具才成功退出。`VersionTimeout` 中 `Attach` 表示首次查询超时，`AfterManagementReset` 表示管理复位后的查询超时。失败不强覆盖补丁。
- P4 v3.2 实测：一次大块 RX 错误后，原整卡 `RES` 方案反复在 `CMD5(0)` 超时；独立 F1 停用/启用在 4 位 20 MHz 和 1 位 400 kHz 下均能恢复到链路校验通过，但 FullMAC 仍未回复版本。若 `Attach` 持续超时，需完全断电，不要循环重试。

## IP 协议栈（`crates/network`）

[`network::run`](../crates/network/src/runner.rs) 驱动一个实现 `network::Device` 的异步以太网设备。`smoltcp` 仍通过同步的 `Port` 处理不含 FCS 的帧，设备 I/O 在 `poll` 之外等待，不需要额外任务或堆分配。

- [示例适配器](../firmware/examples/aic8800_boot/ipv4.rs)转发 MAC 查询、收发和等待操作。设备空闲时须让出执行权并及时返回 `Ok(None)`，不能等到下一帧才返回，否则 DHCP 和 socket 定时器无法推进。
- `transmit` 返回 `Ok(false)` 表示设备未接收该帧。运行器保留同一待发帧，期间最多暂存一帧输入；成功发送后才调用 `tx_done()`。设备错误直接返回给调用方，不在未知链路状态下重试。
- 示例提供单调时钟和轮询回调，记录地址变化、帧计数及持续在线时间。回调可操作 socket，不应自行调用 `poll` 或 `tx_done`。Wi-Fi 断开与重连仍由示例决定。

### 直接使用 Stack

- `Stack::state() -> network::State` 报告 IP 状态：`Configuring` 或 `Online(Ipv4Addr)`；`Online` 只表示已有 IPv4 地址，不代表可访问外网。`Config::Dhcp` 或 `Config::Static { address, gateway, dns }`，静态配置校验单播地址；DHCPv4 租约生效后以 `Static` 由 `Stack::config()` 返回，失效清除。
- `Stack::new(mac, seed, now, config, &mut Slots, &mut Buffers) -> Result<Stack, Error>`：要求非全零单播 MAC，调用方提供每会话重新生成的随机 `seed`、`Instant` 时间源和外部缓冲区。`Slots` 固定 5 个槽位（DHCP 可选，DNS、ICMP echo、UDP、TCP 各 1）；`Buffers` 固定容纳 1514 字节输出帧、TCP 收发各 2920 字节、UDP 收发各 1472 字节、ICMP echo 收发各 16 字节、2 个 UDP 元数据和 2 个 DNS 查询。常见错误：`InvalidMac`、`InvalidAddress`、`InvalidFrame`、`TxPending`、`RouteFull`。
- `Stack::poll(now, rx)` 每次至多收一帧、发一帧；接收帧长 14–1514 字节。上一发送帧未交还时，新接收帧以 `TxPending` 拒绝并保留原帧。`Stack::poll_at(now)` 给出协议定时器截止时间；收帧、发送完成或 socket 活动后也应调用 `poll`。
- `Stack::tx()` 借用待发帧，交给下层后调用 `tx_done()`；`udp()`、`tcp()`、`dns()` 返回对应 socket 与 `Context`；重导出 `Instant`、`Ipv4Cidr`、`DnsQueryType` 及 `dns`/`tcp`/`udp` 模块。链路层默认支持 ARP、ICMP echo 自动应答、DHCPv4、DNS、UDP 和 TCP。

断线后丢弃当前 `Stack` 和 `Slots`，下一次连接只复用 `Buffers` 的存储空间。

**迁移**：移除 `Association::set_ipv4`、`wireless::station::State::Online` 及 `Event::GotIpv4`/`Event::LostIpv4`。改用 `Stack::state()` 查询地址，不再把 DHCP 结果写回无线层。

## 协议与主机测试

- `wireless::sdio::read_card_id`：枚举选卡后传入 F0 单字节读取函数（CMD52，含超时和 R5 检查），从公共 CIS MANFID 读取厂商/产品 ID；`Ok(None)` 表示正常结束但无该元组；最多检查 256 个元组，不访问私有寄存器。
- `wireless::station::State`：`on_event` 按序处理 STA 事件，只跟踪到关联阶段（`Stopped`、`Disconnected`、`Connecting`、`Associated`）；凭据、超时和重连策略由调用方决定，IP 状态由 `network::Stack::state()` 查询。

主机测试不需要开发板，但不能模拟真实电气时序、射频链路或真实网络，**不能替代实板验证**：`fifo` 向聚合每段注入 CRC、超时、I/O 错误和中途取消，验证不续读；`aic8800` 和 `boot` 覆盖错卡、复位失败、重枚举失败、聚合截断和 TX 故障；`network` 通过两个 `Stack` 互发帧或构造报文，覆盖 ARP/UDP、TCP、DNS A、DHCP 配置与过期、ICMP echo、待发帧保留及超长帧拒绝，并运行 `SelfCheck` 状态机（含 ICMP 回复丢失后继续但最终失败）；`provision` 覆盖 `P4W`/`P4N`/`P4S`/`P4T`/`P4R` v1 标签、校验和、两个域名的格式与长度边界；`p4flash` 在 Unix 上用伪终端测试复位和自检配网握手（未封装 `SELF: PASS` 不生效），测试 `--self-check` 与 `--http-host`/`--ntp-host` 的参数约束，以及局域网检查的日志解析、主机/板端双重确认、LAN 路由/邻居匹配和 UDP/TCP 响应校验。入口：

```sh
just test wireless --test fifo --test aic8800 --test boot
just test p4flash sdio_reset
just test
```

## 排查速查

| 现象 | 处理与边界 |
| --- | --- |
| `sdio_probe` 的 `Cmd5` 超时 | 彻底断电重试；超时不证明无芯片。 |
| P4 复位后 `aic8800_probe` 首次 `CMD5(0)` 超时 | 驱动可能自动恢复旧会话；见 `resumed D40LN via CMD52`，失败则完全断电重试。 |
| `aic8800_probe` 未查询身份 | 查看 `SMB` 和 F1 空闲条件；若只等 `AIC: V3 status`，监视器会在按键前退出。 |
| `aic8800_boot` 报 `VersionTimeout` / 接收错误 | 先试显式 SDIO 恢复；不把 `pending=0x10` 或 Q1 非零当成固件正常。 |
| `PatchPresent` 或模块不响应 | 断开 USB 和外接电源等所有供电再接回，不能只按 RESET。 |
| CALIB 轮询超时 | 早期实板曾超过最初 250 次轮询，之后收到迟到的 `START_APP_CFM` 和完成标志；当前最多轮询 6000 次。 |
| 热接管残留 RX | 驱动唤醒芯片并排空旧队列；实板曾在 `pending=0x11, q1=80, misc=4` 时清理一次传输后正常扫描。 |
| 冷启动后错过日志 | 用匹配 ELF 仅监视，再短按 BOOT 重报默认结果。 |
| 启动时 `Instruction access fault` | 一次复位在二级引导入口后、应用加载前出现并自动重启，原因未确定。 |
| 配网失败、认证失败或复位后掉线 | 凭据不落 Flash，重新运行 `just wifi '你的网络名称'`（底层 `probe --wifi-ssid`）；串口路径须可信，`just monitor` 只读。 |
| `Online` 但 ping 不通或自检失败 | 确认 DHCP 网关和 DNS 配置；仅 `just lan` 要求主机和板卡在同一局域网，可对比请求前后的 `arp_rx`、`arp_tx` 和邻居表，排查 AP 客户端隔离或代理路由；`just net` 需确认目标域名可解析且 TCP 80/UDP 123 可达。 |

## 验证状态汇总

**实板联网基线（已提交版 `69f62f2`，P4 v3.2）**：`just net` 通过。日志显示 `resumed=true`、4 位 20 MHz、FullMAC `0x06090101`；扫描、WPA2-PSK/CCMP 配网和 DHCPv4 成功，网关 ARP/Ping 为 true，两次 DNS A 成功，`example.com` HTTP HEAD 返回 200，`time.cloudflare.com` NTP 为 true，最终 `SELF: PASS`。结果仅适用于该版本，未验证跨客户端 LAN、长稳、重连或整芯片复位。

**F1 恢复复测（P4 v3.2，LMAC `0x06090101`）**：完全断电重接后，4 次 P4 热启动扫描均成功，随后 3 轮 `just reset-sdio`（1 位 400 kHz）→ `just probe wifi 12000 'AIC: passive scan complete'`（4 位 20 MHz）均通过。首次热接管排空 1 次 1024 字节传输，启动日志出现一次 WDT 提示，后续 6 次扫描未再出现。7 次扫描均为 `resumed=true`，未采集到冷启动过程。该结果验证了正常 FullMAC 上的 F1 重启，不证明能从此前持续的 `VersionTimeout` 恢复，也未覆盖联网后的大块 RX。

**板端自检失败路径（P4 v3.2）**：以不存在的随机 SSID 运行 `just net`，实板完成 `P4S` / `P4T` 两帧握手、20 MHz 热接管和被动扫描；主机在 `no matching AP` 时非零退出。该用例未建立连接，不验证外网可达性。

以下“实板已验证”记录采集于抽取 `p4-runtime` 和合并 `aic8800_identity` 示例之前，不属于上述 `69f62f2` 基线。

- **实板已验证**：P4 v3.2 上 `p4flash` 烧录 `async_probe`、`sdio_probe`；`sdio_probe` 只读枚举正常；`aic8800_probe` 的正常枚举与 P4 热恢复均通过 4 位 40 MHz 链路和 F1 状态读取，实测 `CCCR rev=3 caps=0x1f`、`speed=0x01/0x03`、F0 FUNCE `[0,1,0,90]`、`pending=0x10 Q1=0x00 misc=0x00`；独立身份查询两次读到 `chip_word=0x67038819 sub_word=0x88190002`；`aic8800_boot` 收到 CINIT、PATCH、54 条表项确认，热恢复 `LMAC=0x06090101`、`features=0x01e877d7`、32 个 STA、4 个 VIF，多次被动扫描返回 40–41 条。
- **主机测试覆盖**：见[协议与主机测试](#协议与主机测试)，模拟设备和对端不能验证真实网络或硬件时序。
- **仍需实板验证**：`aic8800_probe` 的按键查询和忙时跳过逻辑、完全断电到扫描的连续流程、持续 `VersionTimeout` 后的无断电恢复、取消及断开时的资源释放、自动重连与退避、`just lan` 跨客户端互通和短时 42424 端口、长稳运行和整芯片复位。任何后续重构仍需实板复测。
