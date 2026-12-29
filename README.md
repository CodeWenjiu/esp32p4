# ESPP4-A · 裸机 Rust

SmartArduino ESPP4-A DevKit v1.1（ESP32-P4，16 MB Flash）和 Spotpear ESP32-P4 Mini（32 MiB Flash、32 MiB PSRAM）。使用 stable Rust 的预编译目标 `riscv32imafc-unknown-none-elf`、`#![no_std]` 和 `esp-hal`；不需要 ESP-IDF SDK、FreeRTOS 或 nightly `build-std`。Mini 的 HTTPS 使用由 Nix 提供的 Clang 和 BearSSL，无需另外安装交叉工具链。

## 快速路径

[屏幕背板](hardware/README.md)使用独立的 `nix develop .#pcb` 环境。`just pcb` 打开 KiCad 参考板，`just pcb-jlc` 从同一份设计生成嘉立创 EDA 专业版扩展，`just pcb-check` 校验两端输出。默认 `nix develop` 和 direnv 仍用于固件开发。

在 x86_64 Linux 上启用 Nix flakes，进入项目根目录后 `nix develop` 或 `direnv allow`。开发环境提供 Rust、`just` 和[无线固件](docs/wireless.md#固件来源与获取)。主机工具 crate `p4` 由 `just p4` 直接调用；`cargo run` 的裸机 runner 使用 `just p4 check --elf`，只检查镜像且不烧录；工程不再使用 Nu 脚本或 Nushell。

```sh
just p4 boards               # 列出可用板型，不操作设备
just p4 build espp4-a        # 编译默认应用
just p4 build espp4-a wifi   # 只编译无线示例
just p4 check espp4-a        # 构建并检查本地 ELF，不打开串口
just p4 build spotpear-mini  # 编译 Mini 默认（v3.x）监控 ELF
just p4 check spotpear-mini  # 检查 Mini 本地监控 ELF，不打开串口
just p4 check spotpear-mini mini-v1 --release  # 离线检查 v1.3 同一 ELF 的 factory 应用与 SRAM 载荷（mini-ext 为同 bin 别名）
just p4 check spotpear-mini ui --release      # 离线检查 v1.3 独立 Flash-only UI bin（spotpear-mini-ui，别名 ui）
just check                   # 完整本地验证
just p4 combo-check DIR      # 离线解析本地 SiFli af8bdb4a U02C 八个 .h 或同名 .bin，不访问设备
```

`just p4 combo-check DIR` 离线解析已合法取得的 [SiFli `af8bdb4a`](https://github.com/OpenSiFli/SiFli-SDK/tree/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/fw) `platform/fmac/fw` 下同一固定 U02C 版本的八个授权独立文件（WiFi 四段 + BT 四段）：目录内须为八个 `.h`，或与之同名的八个 `.bin`，拒绝混用与重名。校验数据与补丁表，比较 SDIO 参考配置，并在内存中[模拟 ROM → FullMAC → HCI 启动](docs/wireless.md#离线复演组合启动)。不下载、执行或改写固件，不访问设备。通过检查不代表授权或兼容，不能与当前 `g06c0dce` 混用，详见[无线模块参考](docs/wireless.md#d80n-u02c-蓝牙组合冷启动)。

`just` 列出工程任务，`just p4` 列出板型、镜像和设备子命令，`just p4 net --help` 查看具体参数。**`just build` 和 `just check` 只面向整个工程**；单板操作用 `just p4 build espp4-a`、`just p4 check espp4-a wifi`。新增主机子命令只需修改 `tools/p4`，无需添加 recipe。

板型由工作区成员的 `package.metadata.board` 声明，和 Cargo 默认构建成员无关；[一个板型可用多个包，一个包也能为多块板提供目标](docs/board.md#板型与应用声明)。`firmware/` 仅保留 `espp4-a`、`spotpear-mini`、`coprocessor` 三个包。板型 `espp4-a` 的默认且唯一 bin 是 `firmware/espp4-a/src/main.rs`（`bin:espp4-a-beat`；`firmware`、`beat`、`ui` 均选中它）；监控示例在 `firmware/espp4-a/examples/monitor.rs`（target `p4-monitor`，别名 `system`）。`firmware/spotpear-mini`（包 `firmware-spotpear-mini`）提供 v1.3 专用 bin `spotpear-mini-v1`（别名 `mini-v1`、`mini-ext`）、独立 Flash-only bin `spotpear-mini-ui`（别名 `ui`）和 v3.x 监控示例 `firmware/spotpear-mini/examples/monitor.rs`（target `spotpear-mini-monitor`，别名 `system` 且为 Mini 默认；v1.3 须显式选 `mini-v1` 或 `ui`）。其余示例在 `firmware/espp4-a`，可用 `async`、`display`、`math`、`sdio`、`aic`、`wifi`、`hci`、`ble`、`ble-virtual`、`combo-virtual`、`coprocessor`、`bt-preflight`、`bt-rom` 或 `example:<原名>` 选择。两个监控示例共用 `firmware_common::monitor::run(system, soc, board::dropped_log_frames)`。CLI 默认 debug，推荐 `just p4 run espp4-a --release`。

**`just p4 run` 和 `just p4 flash` 都会烧录设备**（`run` 烧录后继续监视且不再自动验收，`flash` 不监视；`probe` 复位但不烧录）。`just p4 test <板型> [应用] [--release]` 只用工作区构建。命令会先复位进入 ROM 核对设备与已装应用镜像，通过后才进入验收，不写 Flash、不创建绑定。验收元数据与规则见[板型与应用声明](docs/board.md#板型与应用声明)。`just p4 ram` 仍执行严格验收并尝试复位恢复。操作设备前先完成下节检查。

Mini v1.3 的 `ui` 支持 [WPA2 断线重连、开机配网和 UTC+8 校时](docs/p4-revisions.md#mini-开机联网与校时)。[课程签到配置](docs/p4-revisions.md#mini-课程签到)完成后，固件用 [`course-schedule`](crates/support/course-schedule/README.md) 自动登录、查课表、校时并执行窗口内签到。在“应用列表 → 课程签到”查看今日课表、教师、逐节签到状态和最近同步时间。默认镜像不含网络和账号配置，不会登录学校服务。

已绑定的 Mini v1.3 + EXT 若 KEY5 用途为 0、未设置读写保护且无错误，可在确认完整备份后运行 `just p4 flash spotpear-mini ui --release --local-setup`。按提示输入 Wi-Fi 和课程账号信息，断电后重新上电即可自动联网、校时和签到，无需额外解锁口令。同板更新时可追加 `--keep-setup` 免输入沿用全部配置，或追加 `--keep-wifi` 只更换课程账号和密码。**能读取完整 Flash 的人可以恢复凭据。** 使用前请阅读[本机配置说明](docs/p4-revisions.md#本机配置)。

## 安全前置：确认版本、备份和分区兼容

**先确认芯片修订版。** [esp-hal 的 P4 支持](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml)要求芯片 revision ≥ v3.0，开发板丝印 v1.1 不是芯片版本。ESPP4-A 数据线接 `UART-DEBUG`（CH340X）；Spotpear Mini 使用 Type-C 原生 USB Serial/JTAG（GPIO24/25，作 defmt 串口，不占用 JTAG 通道，无 probe-rs 调试验证）。运行以下命令（会复位设备）：

```sh
nix shell nixpkgs#espflash -c espflash board-info
```

**板型名称不能代替实板识别。** 烧录前核对芯片 revision、板卡和串口，备份原固件和数据。`p4` 只更新 `0x10000` 处的 factory 应用，不安装引导程序、不改分区表、不负责首次部署，也不支持安全启动、安全下载或 Flash 加密。

- **v3.x HAL 镜像**：核对实际容量与 espflash 默认分区表，不验证已有引导程序。espflash 4.7 的 16/32 MiB 默认布局中 factory 长度均为 `0xfa0000`。ESPP4-A 默认 `beat` 将亮度与可选的封装 Wi-Fi 凭据保存在 `0xfb0000..0xfc0000`（64 KiB），不写 NVS。更换布局或擦除前须备份该区。Mini 不写设置区。
- **Mini v1.3**：`mini-v1`（或同 bin 别名 `mini-ext`）使用原厂引导程序和 15 MiB factory 分区，不能套用 v3.x 的默认布局；另有独立 Flash-only bin `spotpear-mini-ui`（别名 `ui`），用 `just p4 check spotpear-mini ui --release` 离线检查。

确认上述条件后，`just p4 run espp4-a --release` 会通过串口更新默认应用 `beat`（默认 921600），再复位并以 115200 监视 UART0、解码 `defmt`。正常启动应看到 `UI: Slint ready` 并显示系统概览主页；主页右滑或点底部横条进入独立的纵向应用列表，列表左滑、点底部横条或按 BOOT 回主页。页面切换约 220 ms 横向滑入，滑动中的新触摸不触发点击。点列表中的 `Pulse / 08`、`Wi-Fi` 或 `蓝牙 BLE` 打开应用，返回应用列表；主页按 BOOT 直接打开 Pulse / 08 并返回主页。Pulse 内按 BOOT 切换播放/暂停（同时取消进行中的触摸手势）；Wi-Fi 内 BOOT 仍为返回，详情先回候选列表。蓝牙 BLE 面板内返回或 BOOT 只收起面板，不主动断开连接。传输不稳时用 `--baud 460800`（或 `ESPFLASH_BAUD=460800`）降速，编译期日志级别用 `DEFMT_LOG=debug` 调整。

**已接入的 Spotpear Mini 是 v1.3，不能烧录默认的 `system`（v3.x）监控镜像。** 请用 `just p4 check spotpear-mini mini-v1 --release` 或 `just p4 check spotpear-mini ui --release` 离线检查（`ui` 是独立 Flash-only bin `spotpear-mini-ui` 的别名）。

`mini-v1` 的 `ram` 和 `run` 使用同一 ELF，`mini-ext` 只是同一 bin 的别名。`ram` 复位后从 SRAM 运行并严格验收，随后尝试复位恢复，不写 Flash；`run` 更新 factory 后复位并仅监视，不再自动验收，默认采集 10 s 原始 USB 文本（`--capture-ms`/`--expect` 可覆盖，`--expect` 须显式配合 `--capture-ms`）。`mini-v1` 的 `test` 先复位进入 ROM 核对设备与已装镜像，通过后才严格验收，不写 Flash、不建绑定。设备操作只接受工作区构建，不接受 `--elf`。原生 USB 端口可通过[本机绑定](#物理设备与本机绑定)自动定位。验收与心跳细节见[兼容性调查](docs/p4-revisions.md)。

`mini-v1` 的 `flash`/`run` 前须核对完整 32 MiB 备份与原厂布局，必须使用 rev1 stub（`--flash-mode auto` 或 `stub`），只写经核验的应用所在扇区并在写入前建立绑定；`run` 不再自动验收。严格验收由 `just p4 test` 与 `ram` 执行；plain `mini-v1` 的 `probe` 仍只读核对原厂布局且不创建绑定，`ram` 与 `test` 也不创建绑定。`mini-ext` 的无线诊断仅在 Flash 应用且经 USB 显式触发时启用，RAM 路径仍只跑旧自检；`probe`/`net` 会校验绑定与已装镜像。`monitor` 经 USB 输出纯文本，不主动复位。详见[实板兼容性调查](docs/p4-revisions.md)。

首次部署或引导程序、分区表不兼容时，需单独使用带 stub 的原版 espflash（`p4` 不负责首次部署，Mini 亦同）。**这可能重写引导程序和分区表**，请先确认版本并备份。以已构建的 ESPP4-A `async_probe` 示例（Cargo target/ELF `espp4-a-async_probe`，Mini 须匹配 32 MiB 容量）为例：

```sh
nix shell nixpkgs#espflash -c espflash flash --chip esp32p4 --min-chip-rev 3.0 --flash-size 16mb --monitor --log-format defmt target/riscv32imafc-unknown-none-elf/release/examples/espp4-a-async_probe
```

`board-info` 与上述独立 `espflash` 命令均不读取本机绑定；`board-info` 不属于 `just p4` 子命令。

## 物理设备与本机绑定

`just p4 devices` 默认只列出当前 USB 串口和本机绑定，**不打开串口、不复位**，不把 USB 转串口芯片当作 P4。多块板同时接入时，先核对线缆或对比插拔前后的列表；不要让工具盲探未知串口。另有 `--port <端口>` 配合 `--identify`（复位该串口并从 ROM 查询芯片，不上传 stub）或 `--listen-ms N`（只监听启动横幅，不复位）；两者都拒绝自动扫描串口。串口可用 `--port` 或 `ESPFLASH_PORT` 指定，波特率用 `--baud`；`--flash-mode auto|rom|stub` 仅用于 `check`/`flash`/`run`。

- 直接运行 `just p4 run espp4-a`、`just p4 flash espp4-a wifi`、`just p4 probe espp4-a`、`just p4 wifi espp4-a` 或 `just p4 net espp4-a` 等设备命令即可。工具在同一次连接中检查芯片、MAC（已绑定时）、分区表以及需要时的配网镜像，通过后首次自动记录在工作区根目录下的 `.p4flash/<板型>.toml`（目录名沿用历史名称），从子目录启动也复用同一份绑定，后续通过检查时刷新其中的 USB 定位信息；仅更新定位，绑定 MAC 不会自动替换。
- 对于 v3.x HAL 应用，未绑定时仅在唯一 USB 串口与板型 console 匹配时自动选择：`uart` 为 CH340X（`1a86:7523`），`usb-serial-jtag`（Mini）为 `303a:1001`；已绑定时按 USB 序列号或 USB 拓扑唯一匹配（无序列号时使用 Linux `/dev/serial/by-path`）。USB 信息只用于定位，芯片出厂 MAC 决定身份，仅 tty 编号变化无需干预。
- v3.x HAL 应用无法自动选择时，有终端则提示选择序号（无默认），无终端时须用 `--port`/`ESPFLASH_PORT` 指定，不会盲探未知串口。换插孔或转接器后无需解绑；无法唯一匹配或需覆盖时显式指定端口，检查通过后自动刷新 USB 定位信息并保留原 MAC。
- 通用烧录与诊断在复位后的同一次连接中检查身份，失配时不写 Flash、不发配网数据，显式指定端口也不跳过 MAC；大镜像可能已加载 RAM stub。`monitor` 只按端口线索监听，不验证芯片、不写绑定。独立 `espflash` 不使用此绑定。
- **Mini v1.3** 的 `mini-v1`、`mini-ext`、`ui` 设备命令（含 `ram`、`test`）和 `mini-profile`、`mini-course` 默认根据 `.p4flash/spotpear-mini.toml` 定位唯一匹配的原生 USB Serial/JTAG 端口。即使 tty 编号变化也无需指定端口。找不到匹配或出现多个匹配时，工具会停止。可用 `just p4 devices` 查看候选，再用 `--port` 或 `ESPFLASH_PORT` 指定已核实的端口，所有身份校验仍然生效。
- Mini v1.3 尚未绑定时须显式指定端口。普通 `flash`/`run` 在写入前建立绑定，使用 `--local-setup` 时必须已有绑定。`probe`、`ram`、`test` 和 `monitor` 不创建绑定。`mini-ext` 的 `probe`/`net` 必须已有绑定，并校验已装镜像。`mini-profile` 和 `mini-course` 也必须已有绑定，只核对 USB 序列号与绑定 MAC，不主动复位，也不读取 ROM MAC。
- 更换真正的芯片前须确认目标设备，再运行 `just p4 unbind espp4-a` 删除本机绑定；解绑不操作设备，并保留 `.p4flash/` 目录。

## 主机工具 `tools/p4`

主机工具源码在 [`tools/p4/`](tools/p4/src/main.rs)，crate 名为 `p4`，不是固件依赖；它消费 `firmware-common` 的 host 部分（含 `flash_layout`），不再依赖 `board`。`just p4` 直接调用该工具，也可用 `cargo build --release --locked -p p4 --target host-tuple` 单独构建。新增固件包或 bin/example 只需按[板型与应用声明](docs/board.md#板型与应用声明)填写元数据，不需要修改 `justfile` 或脚本。

通用命令：

```sh
just p4 build <板型> [应用] [--release]      # 仅构建，不访问设备
just p4 check <板型> [应用] [--release]      # 构建并检查本地 ELF，不打开串口
just p4 test <板型> [应用] [--release]       # 先复位进 ROM 核对，通过后验收，不烧录、不建绑定
# 以下 Mini v1.3 示例使用已有绑定。未绑定时，mini-v1 的 ram、run、probe 需加 --port /dev/ttyACM0（换成实际端口）。
just p4 ram spotpear-mini mini-v1 --release # 复位 v1.3，从 SRAM 运行并严格验收，随后尝试复位恢复
just p4 run spotpear-mini mini-v1 --release # 更新 factory 应用并从 Flash 启动；仅监视，默认 10 s 原始文本
just p4 probe spotpear-mini mini-v1 --release # 复位 v1.3，只读核对原厂布局并输出 factory MD5
just p4 probe spotpear-mini mini-ext --release # 校验已有绑定及已装镜像，经 USB 触发无线探测，不烧录
just p4 net spotpear-mini 'SSID' --app mini-ext --release # 单轮配网；关联成功后 DHCP+DNS+HTTP+NTP/网关自检
just p4 mini-course                         # 已绑定 Mini，通过可信直连 USB 配置课程账号，不主动复位
just p4 mini-course-check                   # 电脑通过 Mini 的 HTTPS 客户端读取课程服务时间，无需账号
just p4 mini-course-check --login           # 电脑隐藏输入学号和密码，只验证一次登录，不操作板卡
just p4 mini-course-check --schedule        # 登录一次并只读验证今日课表，不提交签到或打印课表
just p4 mini-profile                        # 监听已绑定 Mini 的 USB，配合 ui 导出封装的 WPA2 配置，不主动复位
just p4 mini-key-status                     # 会复位 Mini v1.3，只核对 KEY5 配置，不读取密钥内容
just p4 run <板型> [应用] [--release]        # 烧录、复位并监视；不再自动验收
just p4 flash <板型> [应用] [--release]      # 烧录、复位，不启动监视器
just p4 probe <板型> [应用] [--release]      # 复位并校验芯片/分区，不烧录
just p4 monitor <板型> [应用] [--release]    # 仅监听串口，不主动复位
just p4 coprocessor <板型> [--release] [--survey] # 复位联测；可选热态 Wi-Fi 被动扫描，不烧录
just p4 devices [--port <端口> (--identify | --listen-ms N)]
just p4 unbind <板型>                        # 删除本机绑定，不访问设备
just p4 combo-check DIR                      # 离线解析本地 SiFli af8bdb4a U02C 八个 .h 或同名 .bin，不访问设备
```

`just p4` 的 `build/check/test/run/flash/monitor/probe` 子命令通过 `cargo build --message-format=json-render-diagnostics` 定位 ELF，多包板型由元数据决定 `cargo -p`。已有镜像可用 `--elf PATH` 跳过构建；`test`、`ram` 与 Mini v1.3 的 `mini-v1`、`mini-ext`、`ui` 设备命令只接受工作区构建。使用 `--elf` 时，只有 `build` 与 `check` 可省略板型。设备命令需要板型以校验绑定（`monitor` 只监听，不读取 ROM MAC 或写绑定）。`just p4 check` 只检查本地 ELF，不接受采集选项。`just p4 test` 先复位进入 ROM 核对设备与已装镜像，通过后才进入验收，不写 Flash、不创建绑定；验收元数据见[板型与应用声明](docs/board.md#板型与应用声明)。`just p4 ram` 仍严格验收并尝试复位恢复。`monitor` 默认采集 15000 ms；`run`、`probe`、`monitor` 支持 `--capture-ms N` 和 `--expect TEXT`，其中 `run`/`probe` 的 `--expect` 必须显式配合 `--capture-ms`（`mini-v1` 的 `probe` 在复位回正常启动后采集 USB 文本）。`run` 不再自动验收，Mini 无采集参数时默认采集 10 s 原始 USB 文本。普通采集未指定子串时，固件报错不会自动判失败；无线诊断有额外完成标记，见[无线模块参考](docs/wireless.md)。Mini 的 `mini-ext` 仅支持上述单轮 `net` 自检，密码在本地终端交互输入，经 USB 传递临时 PMK，面向 2.4 GHz WPA2；实测用不存在的 SSID 一次性配网后收到 `Disconnected`，不能视为联网成功。仅使用可信 USB 连接，不刷写 C6 固件。实测细节与限制见[兼容性调查](docs/p4-revisions.md#mini-ext-实测)。

v3.x HAL 镜像的烧录传输方式按 **factory 应用镜像大小**自动选择，不计 ELF 调试符号：小于 128 KiB 走 ROM（1 KiB 块），其余使用 espflash 的 RAM stub（16 KiB 块，压缩后更小时采用压缩）。stub 每次连接都要先上传到 RAM，并不写入 Flash；128 KiB 是经验阈值，不是实测的最优分界。`just p4 check` 可离线预览所选传输方式；需要对比或回退时用 `--flash-mode auto|rom|stub`（或 `P4FLASH_MODE`）覆盖。`just p4 probe` 始终走 ROM，`just p4 monitor` 不启动下载器。

主机工具先比对应用 MD5，相同则跳过写入并显示 `application unchanged`。各阶段输出从工具启动起算的毫秒累计耗时，不含 Cargo 构建时间；实际写入时终端进度条显示已写块数、总块数和校验状态，重定向 stderr 时只输出分行日志。两条路径都保留分区检查、未变化跳过、写后 MD5 校验和硬件复位。stub 写入完成后发送不重启的 `FLASH_DEFL_END`；ROM 路径不发 `FLASH_END`，避免这块 P4 上 `espflash` 4.7.0 校验通过后报 `FlashEnd` 的问题（[上游修复](https://github.com/esp-rs/espflash/pull/1119)）。ROM 路径已在 ESP32-P4 v3.2 上烧录迁移前版本的 `async_probe` 和 `sdio_probe` 验证。单独 `espflash` 不读取 Cargo `[env]`；`espflash --skip-update-check list-ports` 可只检查串口枚举。

无线操作：

```sh
just p4 wifi espp4-a ['网络名称'] ['密码']     # 复位、配网；隐藏输入密码或使用 WIFI_SSID
just p4 net espp4-a ['网络名称'] ['密码']      # 复位、配网并做板端自检；也承载各诊断模式
just p4 net espp4-a '网络名称' --lan            # Linux 主机局域网检查，默认 5 轮
just p4 net espp4-a '网络名称' --bench          # Linux 主机局域网吞吐基准，默认 10 轮
just p4 net espp4-a '网络名称' --download [URL] # 板端 HTTP GET 测速，默认从 Cloudflare 下载 5 MiB
just p4 ble espp4-a                             # 复位已安装的 ble 示例并被动扫描，不烧录
just p4 ble espp4-a --peer random:C2:12:34:56:AB:CD  # 或 public:AA:BB:CC:DD:EE:FF
just p4 ble espp4-a --app ui --release --inspect  # 复位，只读检查运行中的 FullMAC 共存配置，不发 HCI
just p4 ble espp4-a --app ui --release          # 复位匹配 UI 并显式选 BLE（热接管）
just p4 ble espp4-a --app ui --release --cold-combo <目录> --sdio-coant-base <已确认基址>  # 授权八文件（.h 或同名 .bin）+ 已确认基址
uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a  # 复位已安装的 ble_virtual，不烧录
just p4 sdio espp4-a reset                      # 复位 P4 并重启 SDIO F1，会中断连接
just p4 sdio espp4-a timing [--mhz 40 --phase 1 --divider 4]
```

- `just p4 wifi` 和 `just p4 net` 的诊断模式默认使用 `wifi` 应用（`example:espp4-a-aic8800_boot`），可用 `--app 应用选择器` 或 `--elf PATH` 替换；支持 `--release` 和 `--capture-ms N`。省略 SSID 时读取 `WIFI_SSID`；省略密码时在终端隐藏输入，后续选项可直接传入。直接传入密码会留在 shell 历史和进程列表中，**不要把密码写入配置或固件**。
- `just p4 net` 替代旧的 `net`、`stress`、`lan`、`bench`、`download`。`--rounds N` 取 1–30，默认 1；`--http-host HOST`、`--ntp-host HOST` 控制板端自检目标（默认 `example.com`、`time.cloudflare.com`）。`--download [URL]` 省略 URL 时使用 `http://speed.cloudflare.com/__down?bytes=5242880`，也可传局域网明文 `http://` URL。`--lan`（默认 5 轮）与 `--bench`（默认 10 轮）互斥，两者都可用 `--rounds` 覆盖轮数。`--sdio 20|40`（默认 20）仅用于自检和下载，40 固定四线、模块分频 4、采样相位 1。各模式互斥；`--lan`/`--bench` 依赖 Linux 的 `ip` 和 `ping`。
- `just p4 ble --inspect` 用于[检查运行中的蓝牙共存配置](docs/wireless.md#只读检查运行中的共存配置)，不启动无线固件，不代表实测连接成功。
- `just p4 ble` 只复位已安装的匹配应用并发送校验请求，**不烧录**；默认是独立 `ble` 示例（`example:espp4-a-ble`，须先用 `just p4 flash espp4-a ble` 更新），可用 `--app ui` 选默认 UI（`bin:espp4-a-beat`；`--release` 须与已安装 UI 匹配）。独立 `ble` 示例、`--inspect` 与 `hci_probe` 等诊断独占 SDHOST；热态只尝试接管 AIC 上已运行且空闲的兼容 SDIO combo，当前板普通 Wi-Fi 固件没有启用 HCI，不支持热接管。默认 UI 的 `radio::task` 只有经 HCI 确认的兼容组合固件（或显式冷启动 bundle）才通过 `mux` 以两个虚拟端口并发运行 Wi-Fi 与 BLE（物理 SDIO 传输逐一串行）；当前普通 Wi-Fi 固件仍只走单 Wi-Fi 路径，若提示“当前固件未启用 BLE”，可返回应用列表点 Wi-Fi，无需重启。热接管失败或已进入 HCI 后不自动切换。冷启动需已确认基址，并通过 `--cold-combo <目录>` 提供与 `combo-check` 相同的八个授权独立文件（同一固定 SiFli `af8bdb4a` U02C 版本，目录内为八个 `.h` 或同名八个 `.bin`，拒绝混用与重名，不自动下载）：默认 UI 用 `just p4 ble espp4-a --app ui --release --cold-combo <目录> --sdio-coant-base <已确认基址>`，仅支持 `Scan`、不支持 `--peer`，主机工具校验镜像后复位、不烧录，扫描后在屏幕操作；独立 `ble` 示例仍可另加 `--peer`，默认被动扫描 5 秒，指定 `--peer random:...` 或 `--peer public:...` 时只对匹配的可连接广播短连接，读取 GAP 设备名后断开。默认 UI 不下载或内嵌蓝牙补丁，**无实板射频或双无线验证，仅虚拟控制器/Bumble 主机联测成功**；详见 [BLE 中心设备](docs/wireless.md#ble-中心设备)与[组合冷启动](docs/wireless.md#d80n-u02c-蓝牙组合冷启动)。
- `just p4 ble-virtual` 默认复位已安装的 `ble_virtual` 示例（`example:espp4-a-ble_virtual`），先核对本地 ELF 与已安装应用匹配，**不烧录**；应用须先用 `just p4 flash espp4-a ble-virtual` 更新，运行时由主机提供 Bumble：`uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a`（首次 `uv` 可能下载 Python 依赖）。BLE 主机栈在 P4 运行，两个控制器和外设在电脑上的 Bumble 内存链路中；仅经 UART0 实时转发 H4，不使用 SDHOST、AIC、系统蓝牙或射频，也不依赖组合固件。P4 v3.2 已跑通虚拟扫描、连接、GATT 设备名读取和断开，**不能据此认为 AIC 射频可用**。
- `combo_virtual`（别名 `combo-virtual`）只接管普通 Wi-Fi 热态：实板被动 Wi-Fi 扫描 + 电脑 Bumble 虚拟 BLE，经生产 `mux`，不能当成板载 BLE 射频。先 `just p4 flash espp4-a combo-virtual --release`，再由 `uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a --app combo-virtual --release` 复位运行（只复位并先核对已装 ELF，不烧录）；详见[实板 Wi-Fi 与虚拟 BLE 并发](docs/wireless.md#实板-wi-fi-与虚拟-ble-并发)。
- `just p4 coprocessor espp4-a [--release]` 默认复位已安装的 `coprocessor` 示例（`example:espp4-a-coprocessor`），先核对本地 ELF 与已安装应用匹配，再经 UART0 验证 `Ready`、服务协商、状态快照和 CRC32，**不烧录**、无需按键；应用须先用 `just p4 flash espp4-a coprocessor --release` 更新。电脑是主机，P4 运行 `firmware-coprocessor` 服务；默认验证 64 字节控制帧和独立的 1–1536 字节数据包，不访问无线芯片。可用 `--survey` 追加一次已有普通 Wi-Fi 固件的被动信道统计，不是 AIC/C6 原生镜像。恢复默认 UI 用 `just p4 flash espp4-a --release`。
- `just p4 sdio` 的 `reset` 和 `timing` 同样支持 `--app`、`--elf`、`--release`、`--capture-ms`。`timing` 默认 40 MHz、相位 1、分频 4，只做被动扫描，不配网；大块读取失败后可能需要整板断电，不要自动循环测试。
- 密码、配网、计时和协议边界详见 [无线模块参考](docs/wireless.md)。串口默认按板型 console 自动选择；无法自动选择时用 `--port` 或 `ESPFLASH_PORT` 指定。已绑定时仍按[本机绑定](#物理设备与本机绑定)定位并校验 MAC，不能仅凭板型推断实际接线。

## 工作区与工程边界

根工作区自动收录 `firmware/*`（默认成员）、`crates/*/*` 和 `tools/*`。`crates/<职责>/<包名>` 的中间目录只用于分类，不创建子工作区。所有包共享 `Cargo.lock` 和 `target/`，库路径集中在根 `Cargo.toml`，各包用 `workspace = true` 显式选用。

换一块 P4 板时，先区分**芯片提供什么、板子接了什么、固件启动什么**。`Board<M>` 分为 `soc` 与 `devices`，推荐解构为 `let Board { soc, devices } = ...` 后按需移交。例如 `soc.runtime` 只持有两个定时器组，固件调用 `System::run` 或底层 `p4_system::runtime::run*` 才会启动执行器；需要板型分配通道或接线的资源单独交出，例如 `devices.graphics` 包含 PPA 和选定的 DMA2D 通道。

| 库目录 | 职责 | 包 |
| --- | --- | --- |
| [`platform/`](crates/platform/) | 与板型无关的 P4 启动、运行时、监控、调频、早期 v1.3 平台和图形操作 | `p4-system`、`p4-runtime`、`power-management`、`p4-v1`、`p4-graphics` |
| [`bsp/`](crates/bsp/) | 板级契约和资源分配；仅 `board` 组合具体板型和接线 | `board-core`、`board` |
| [`drivers/`](crates/drivers/) | 面板显示适配和触控驱动，不依赖具体板型或 Slint | `display`、`touch` |
| [`connectivity/`](crates/connectivity/) | 通信协议、网络栈和 P4 传输适配 | `wireless`、`bluetooth`、`network`、`p4-tls`、`coprocessor`、`p4-wifi` |
| [`ui/`](crates/ui/) | 共享应用界面、Slint 窗口与渲染后端 | `demo-ui`、`slint-window`、`slint-backend` |
| [`support/`](crates/support/) | 固件启动辅助、Flash 布局、配置持久化、课程调度和 SRAM 热点标记 | `firmware-common`、`settings`、`course-schedule`、`ram-hot` |

任务选择、连接策略和内存预算留在 `firmware/*`。例如只需要 P4 系统监控时，直接使用 `p4-system`，不必引入具体板型、屏幕或无线模块。

### 各包职责

#### `firmware/`

- `firmware/espp4-a/`：ESPP4-A 固件包（`firmware-espp4-a`），包含默认应用 `beat`（[`src/main.rs`](firmware/espp4-a/src/main.rs)，Cargo target/ELF `espp4-a-beat`）、[`examples/monitor.rs`](firmware/espp4-a/examples/monitor.rs)（target `p4-monitor`，别名 `system`）和其他硬件示例（Cargo target/ELF `espp4-a-<原名>`）。`main.rs` 与 [`src/device.rs`](firmware/espp4-a/src/device.rs) 负责初始化具体板、选择监控项、创建 Embassy 任务和事件队列实例、决定 CPU/堆/PSRAM 预留与 BOOT/应用策略；启动、时钟和采样使用 `p4-system` 及其 `runtime` 入口，其下为两代共享的无 HAL `p4-runtime` 执行器；[`src/radio.rs`](firmware/espp4-a/src/radio.rs) 单任务通过唯一 `p4_wifi::sdio::WirelessHost` 持有 SDHOST，Wi-Fi/蓝牙启动路径与 `mux` 组合条件见下文与[无线模块参考](docs/wireless.md)；[`src/wifi.rs`](firmware/espp4-a/src/wifi.rs)、[`src/ble.rs`](firmware/espp4-a/src/ble.rs) 与 [`src/ble_boot.rs`](firmware/espp4-a/src/ble_boot.rs) 实现协议与 BLE bundle 接收/只读诊断，并在裸机 release 由 [`ram-hot.x`](firmware/espp4-a/ram-hot.x) 放置片内 SRAM 热路径（规则见[板级资源](docs/board.md#取用资源)）；示例不使用 Slint、堆或该链接脚本。`esp-bootloader-esp-idf` 仅生成兼容标准启动镜像的应用描述符，不构建或链接 ESP-IDF SDK。

- `firmware/spotpear-mini/`（包 `firmware-spotpear-mini`）：提供 v1.3 专用可启动 bin `spotpear-mini-v1`（别名 `mini-v1`、`mini-ext`）、独立 Flash-only bin `spotpear-mini-ui`（别名 `ui`，入口 [`src/ui_main.rs`](firmware/spotpear-mini/src/ui_main.rs)）和 v3.x 默认监控示例 [`examples/monitor.rs`](firmware/spotpear-mini/examples/monitor.rs)（target `spotpear-mini-monitor`，别名 `system`）。[`src/main.rs`](firmware/spotpear-mini/src/main.rs)、[`mini.x`](firmware/spotpear-mini/mini.x) 等保留早期启动与 SRAM/Flash 入口，固件保留任务和 USB 诊断协议；不链接 v3 HAL，复用 `p4-runtime` 的无 HAL 执行器。v1.3 的 PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化和 ECO1 AXI GDMA 内存拷贝由 [`crates/platform/p4-v1/`](crates/platform/p4-v1/) 承载。Mini 默认 `system` 仅面向 v3.x，v1.3 须显式选 `mini-v1`（或同 bin 别名 `mini-ext`）或独立 Flash-only 的 `ui`；`just p4 check spotpear-mini ui --release` 离线检查 `ui`。详见[兼容性调查](docs/p4-revisions.md)。启动核用 `p4_v1` 的 RMT TX0 驱动 GPIO10 板载 WS2812B，并在共享定时器上运行 40 Hz 动画任务：第二核原有节拍经 `system` 校验后才允许动画，4 s 呼吸并循环青绿、冰蓝、淡紫渐变，按住 BOOT 平滑融入暖色、松开恢复，节拍异常常红；灯珠无回读。
- `firmware/coprocessor/`（包 `firmware-coprocessor`）：纯设备端固件核心库，`Service::handle` 按启动会话处理控制帧，`serve` 处理纯控制请求，`serve_packets` 增加收发队列及异步 `Processor`；不生成镜像、不声明板型，不假设启动代码、无线寄存器或执行器，由 `firmware/espp4-a` 的 `coprocessor` 示例使用。

#### `crates/platform/`

- [`crates/platform/p4-system/`](crates/platform/p4-system/src/system.rs)：P4 v3.x 启动核的无堆系统入口。`System::init` 返回系统和外设，`System::run` 接管定时器并启动共享时间服务与执行器，默认动态调频，也支持 `PowerPolicy::Fixed`。监控按需采样，不自动创建采样任务。[`clock`](crates/platform/p4-system/src/clock.rs)（`p4_system::clock`）负责 P4 启动与切换硬件时钟；[`runtime`](crates/platform/p4-system/src/runtime.rs)（及 [`runtime/alarm.rs`](crates/platform/p4-system/src/runtime/alarm.rs)）提供 v3 HAL 定时器、共享时间服务与 `run`/`run_with_idle_hook`/`run_with_hook`、`start_time`、`Timers`、`OneShot`。`p4_system::time` 等外部系统接口不变。见[系统服务与最小示例](docs/board.md#系统服务与最小示例)。
- [`crates/platform/power-management/`](crates/platform/power-management/src/lib.rs)：无堆调频库，按启动核负载和各任务的最低主频请求选档，提供可嵌套的总线时钟锁；[分频计划与锁存顺序](crates/platform/power-management/src/plan.rs)仍在原处且与 HAL 无关，共享库不依赖 HAL、执行器、Slint 或板级 BSP。P4 时钟驱动在 [`p4_system::clock`](crates/platform/p4-system/src/clock.rs)。
- `crates/platform/p4-runtime/`：两代共享的无 HAL 运行时。[`executor.rs`](crates/platform/p4-runtime/src/executor.rs) 提供按 `Hart` 隔离的 Embassy 执行器（`run_on`）、`__pender` 目标分发与 WFI 计时，由平台注入睡前准备和等待函数；v3 只使用启动核，v1.3 可选 worker；[`metrics.rs`](crates/platform/p4-runtime/src/metrics.rs) 提供 `TaskTime`、`stack_usage`，[`telemetry.rs`](crates/platform/p4-runtime/src/telemetry.rs) 提供 `SystemMemory`、`TaskLoad`、`Sample`；[`dma.rs`](crates/platform/p4-runtime/src/dma.rs) 提供 AXI GDMA 描述符链与分批常量；[`psram.rs`](crates/platform/p4-runtime/src/psram.rs) 提供 PSRAM 预留算法与主机测试。不绑定 HAL 定时器，不依赖板型或协议库。
- [`crates/platform/p4-v1/`](crates/platform/p4-v1/)：v1.3 早期芯片的无堆平台库，承载 Mini 现有的 `esp32p4` PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化与 ECO1 AXI GDMA 内存到内存拷贝（仅 128 B 对齐的内部 SRAM/已映射 PSRAM 静态缓冲，不含 PPA/DMA2D）；支持经 `Startup::start_worker()` 可选启动第二核（worker 独立 CLIC 和执行器、独立栈，共享时间队列，双向 IPI；仅启动核操控 DMA、USB 和动态调频）。不链接 v3 HAL，不包含固件启动、任务和 USB 诊断协议。
- [`crates/platform/p4-graphics/`](crates/platform/p4-graphics/)：无面板依赖的 RGB565 图形库，提供布局、`Mask`/`Accelerator` 和面向 v3 HAL 的 PPA/DMA2D 操作；不依赖 `display`、板级 BSP、执行器或 Slint，不用于 Mini 的 v1.3 路径。

#### `crates/bsp/`

- [`crates/bsp/board-core/`](crates/bsp/board-core/src/lib.rs)：定义 `Model`（`Peripherals`、`Soc`、`map`）与 `Board<M>`（`soc`、`devices`），共享能力接口 `Button`、`Led`、`Console`、`Io` 与 `Header`，以及 [`p4`](crates/bsp/board-core/src/p4.rs) 的 `Soc`（`runtime`、`entropy`、`tsens`、`sha`、`flash`）、GPIO 按钮/状态灯、UART 接收和 SDIO Slot1 资源契约 `SdioSlot1`。仅需通用能力的库依赖 `board-core`；无屏板型只依赖 `board-core` 即可在本地实现 `Model`，不依赖具体板型或外设驱动。
- [`crates/bsp/board/`](crates/bsp/board/src/lib.rs)：定义 `Display` 和 `Touch` 能力，重导出 `board-core` 的 `Model`、`Board<M>`、能力接口与 `p4`。`P4DevKit` 的 `Soc` 为 [`board_core::p4::Soc`](crates/bsp/board-core/src/p4.rs)，包含 `runtime`、`entropy`、`tsens`、`sha` 和 `flash`；`Board<M>` 分为 `soc` 与 `devices`，`Model` 自身即具体设备结构。[`smartarduino`](crates/bsp/board/src/smartarduino/mod.rs) 是 SmartArduino ESPP4-A 的具体 BSP，`P4DevKit` 持有 `boot`、`debug_rx`、`io`、`network`、`psram`、`display`、`touch`、`graphics` 和 `extras`，无 `led`（板上仅有电源 LED），并重导出 `Boot`、`DebugRx`、`WirelessParts` 和 `TouchParts`；`boot` 封装 GPIO35 低电平有效，`debug_rx` 将 GPIO37/38 的 UART0 接到 `esp-log`（UI 启用缓冲后使用 512 B 无堆队列和 TX FIFO 中断续发，RX 仍同步 `try_read`），`psram` 提供独立于显示资源的原始 PSRAM token；`network` 保留 SDHOST 与 Slot 1 GPIO14–19 的分配，GPIO54 留在板型且不主动驱动，并提供 `board_core::p4::SdioSlot1` 契约；显示与触控引脚保持私有。[`spotpear`](crates/bsp/board/src/spotpear.rs) 的 `Mini` 是 Spotpear ESP32-P4 Mini（32 MiB Flash、32 MiB PSRAM）的 BSP：`boot` 为 GPIO35 低电平有效，`debug_rx` 使用 GPIO24/25 原生 USB Serial/JTAG 作 defmt 串口且不占用 JTAG 通道（无 probe-rs 调试验证），`psram` 为原始 PSRAM token，`rgb_data`/`rmt` 仅保留 WS2812B（GPIO10）token，另有 `sdhost`、`usb_hs` 与 `p3`（P3 引脚 3–12：GPIO7/8/14–19/6/54，GPIO7/8 与 P2 共用）；P3 是扩展排针而非板载 SDIO 设备，无显示、触控、LED 或通用 `io`；EXT 屏幕/触控由 `ui` 固件直接驱动。`board` 不依赖 `p4-wifi` 或 `wireless`。换板步骤、API 与 JP2 引脚表见[板级资源](docs/board.md)。

#### `crates/drivers/`

- [`crates/drivers/display/`](crates/drivers/display/src/lib.rs)：无堆显示适配库，不依赖板级 BSP、执行器或 Slint。保留 `Profile`、`st7102::PORTRAIT_480X854` 和 `p4::{Panel, Display, Frame, Backlight}` 等显示相关 API，负责 ST7102 4.96 寸竖屏配置及 ESP32-P4 的 DSI/VDMA 扫描出帧；`Panel::new` 只通过调用方传入的一次预留回调取得两帧内存。RGB565 布局、`Mask`/`Accelerator` 与 PPA/DMA2D 操作在 `p4-graphics`。
- [`crates/drivers/touch/`](crates/drivers/touch/src/lib.rs)：无堆触控接口，提供异步 `Controller::read` 和通用 `Report`（`Unchanged`、`Released`、`Single`、`Multiple`）；具体芯片由 BSP 选择，应用不依赖芯片或私有错误，本库不依赖 Slint。

#### `crates/connectivity/`

- [`crates/connectivity/coprocessor/`](crates/connectivity/coprocessor/src/lib.rs)：独立无堆 `no_std` 控制协议库，定义固定 64 字节帧、异步 `Link` 与单事务 `Client`，支持启动通知、能力协商、状态查询、CRC32 校验和 `BulkLink` 整包传输；不依赖 HAL、执行器、具体板型或无线芯片，不是 AIC ROM/HCI 协议。
- `crates/connectivity/wireless/`：SDIO 探测、AIC8800 固件校验与加载、Wi-Fi 关联、WPA2 和配网协议。向上提供以太网帧，不管理 IP 地址，不依赖 HAL、执行器或具体板型。
- [`crates/connectivity/bluetooth/`](crates/connectivity/bluetooth/src/lib.rs)：`no_std` 无堆 BLE 中心主机库，基于 Trouble host 0.8 与 `bt-hci` 的 `ExternalController`，负责 HCI 协议与 `wireless::aic8800::hci` mailbox 之间的无堆传输桥接、扫描、限定目标的短连接、GAP 设备名读取及断开流程，并提供 UI 用的 `interactive` 长期会话（24 条结果缓存、重扫、单连接与断开）；不持有 SDIO、具体引脚或执行器，由固件提供已运行的 mailbox 与执行器。默认 UI 的蓝牙 BLE 应用与 [`ble`](firmware/espp4-a/examples/ble.rs) 示例共用它，详见 [无线模块参考](docs/wireless.md#ble-中心设备)；[`ble_virtual`](firmware/espp4-a/examples/ble_virtual.rs) 示例也复用其协议流程，将主机栈放在 P4 并经 UART0 实时转发 H4 到主机 Bumble 内存链路。
- [`crates/connectivity/p4-wifi/`](crates/connectivity/p4-wifi/src/lib.rs)：[`p4_wifi::sdio`](crates/connectivity/p4-wifi/src/sdio.rs)（含 [`sdio/radio.rs`](crates/connectivity/p4-wifi/src/sdio/radio.rs)）负责 ESP32-P4 SDIO Slot 1 主机传输与诊断，[`p4_wifi::Wifi`](crates/connectivity/p4-wifi/src/lib.rs) 和 [`p4_wifi::aic8800::SessionAdapter`](crates/connectivity/p4-wifi/src/aic8800.rs) 提供 IP 会话适配与异步应用入口。通过 `board_core::p4::SdioSlot1` 接收 SDHOST 和接线，不依赖 `board` 或执行器。
- `crates/connectivity/network/`：基于 `smoltcp` 的无堆 IPv4 协议栈，负责 DHCP、ARP、ICMP、DNS、UDP 和 TCP；`Device`/`Session` 是网络芯片到 IP 栈的统一边界，提供按需的 `Resources<TCP, UDP>` 缓冲池，不依赖具体网卡。

#### `crates/ui/`

- [`crates/ui/demo-ui/`](crates/ui/demo-ui/src/lib.rs)：Slint 节奏应用库（包 `demo-ui`），编译 `.slint`，提供系统概览主页、应用列表、Pulse、Wi-Fi 面板、蓝牙 BLE 面板、节拍逻辑、触控/按键/监控事件消费和主机测试。生产依赖 `slint-window`（窗口、软件双缓冲与输入）和 `p4-runtime::telemetry`，测试使用 `slint-backend` 与 `display`；不持有具体板，不初始化硬件、不调度任务，也不注册堆；主页、应用列表、Pulse 与 Wi-Fi/蓝牙 BLE 面板支持 480×800 和 480×854（无线面板底部锚定到较短窗口），不做任意尺寸自适应。将应用库放在 `crates/` 是为了脱离具体板做主机测试并供其他固件/板型复用，板启动、采样策略、任务/队列和堆策略仍留在各自 `firmware/*`。
- [`crates/ui/slint-window/`](crates/ui/slint-window/src/lib.rs)：不依赖 HAL 的 `no_std` Slint 窗口库（`platform`、`input`），提供 `Ui`/`Offscreen`、软件双缓冲绘制、指针输入以及 `Update`/`Slide`/`Overlay` 渲染策略；由应用提供时钟、分配器与事件策略。Mini 的 UI 详见[兼容性调查](docs/p4-revisions.md)。
- [`crates/ui/slint-backend/`](crates/ui/slint-backend/src/lib.rs)：`no_std` RGB565 Slint 渲染与裸机后端（`scene`、`slide`、`cache`、`surface`、`strip`），重导出 `slint-window` 的 `Ui`、`Offscreen`、`Update`、`Slide`，保留 PPA/Scene/Strip 与 ESPP4-A 后端；`p4` 模块仅用于裸机，使用应用传入的 `Panel`、`Graphics` 和工作区提供渲染适配；UI 由应用作为独立 Embassy 任务调度，只有该任务操作 Slint。不依赖具体 BSP、应用或 `firmware-common`，也不注册全局分配器；Slint 仍需应用堆。

#### `crates/support/`

- [`crates/support/ram-hot/`](crates/support/ram-hot/src/lib.rs)：`#[ram_hot]` 将裸机热点函数标记到 `.text.ram_hot`，由最终固件的链接脚本决定是否放入 SRAM。

- [`crates/support/firmware-common/`](crates/support/firmware-common/src/lib.rs)：负责共享监控入口 [`firmware_common::monitor::run(system, soc, board::dropped_log_frames)`](crates/support/firmware-common/src/monitor.rs)、固件启动/诊断、[`firmware_common::psram::Psram`](crates/support/firmware-common/src/psram.rs) 预留，以及与工具共享的 [`firmware_common::flash_layout`](crates/support/firmware-common/src/flash_layout.rs)（espflash 4.7 在 16/32 MiB 上 factory 上限均为 `0xfa0000`）；提供 `firmware_common::monitor_boot`、panic 处理和应用描述符，不选择具体板级 BSP，也不重导出执行器或无线驱动。PSRAM 预留算法与测试在 [`p4-runtime`](crates/platform/p4-runtime/src/psram.rs)，`firmware_common::psram::Psram::new` 仍作 v3 HAL 封装；预留不占堆，`p4` 工具只消费其 host 部分。
- [`crates/support/settings/`](crates/support/settings/src/lib.rs)：无堆设置日志库，保存亮度与可选的 AES-256-KW 封装 Wi-Fi PMK，启动只读扫描、双区 CRC 记录与最终提交字由库实现，不依赖 HAL、执行器或具体板型；ESPP4-A 16 MiB 默认布局的设置常量见 [`firmware_common::flash_layout`](crates/support/firmware-common/src/flash_layout.rs)。

#### `tools/`

- [`tools/pcb-bridge/`](tools/pcb-bridge/src/main.rs)：主机端背板几何参数解析与校验，供[双后端生成器](hardware/README.md)使用。

- [`tools/p4/`](tools/p4/src/main.rs)：主机端构建、设备更新与无线诊断工具，crate 名为 `p4`，由 `just p4` 直接调用，不是固件依赖；消费 `firmware-common` 的 host 部分，不再依赖 `board`。

### 固件与库的组合

`aic8800_boot` 与默认 `beat` 用 `wireless` 建立关联，由 [`p4_wifi::aic8800::SessionAdapter`](crates/connectivity/p4-wifi/src/aic8800.rs) 将其适配为 `network::Session`，再交给 [`p4_wifi::Wifi`](crates/connectivity/p4-wifi/src/lib.rs)。`Wifi::run` 通过 `network::run_with` 同时驱动设备和[异步应用](docs/wireless.md#使用-wifirun)。提供以太网帧的其他网络芯片可以复用这一层。两个协议库的生产代码互不依赖。

默认应用 `beat` 的固件入口和 [`firmware/espp4-a/examples/`](firmware/espp4-a/examples/) 的硬件示例都用 `Board::<P4DevKit>::new` 构造 SmartArduino 板，入口只初始化一次芯片；返回的 `soc` 与 `devices` 可按需移交，`devices` 即 `P4DevKit`；BSP 安装日志、配置 BOOT，其他资源按需使用。

```rust
use board::{Board, Io, smartarduino::P4DevKit};

let mut devices = Board::<P4DevKit>::new(esp_hal::init(Default::default())).devices;
let pin = devices.io.take(0);
firmware_common::monitor_boot(devices.boot)
```

`display`、`sdio_probe`、`aic8800_probe`、`aic8800_boot`、`hci_probe`、`ble`、`ble_virtual`、`combo_virtual`、`coprocessor`、`bt_preflight` 和 `bt_rom` 专用于 ESPP4-A，使用原板接线；Spotpear Mini 目前提供 `Board::<spotpear::Mini>::new`、监控示例及 v1.3 的 `mini-v1`/`ui` 固件；`ui` 的屏幕、触控及 WPA2 联网已在实板确认，Wi-Fi/BLE 共存尚未实板验证，不能直接把 ESPP4-A 硬件示例套用到 Mini；其他板需提供自己的 `Model` 实现和入口。

## 示例用途

`just p4 run`/`flash` 运行示例会**烧录设备**，须先确认芯片版本并备份；`just p4 test` 不烧录，先复位进入 ROM 核对，通过后验收。无线操作细节、限制和排查见 [无线模块参考](docs/wireless.md)。多数示例源码位于 `firmware/espp4-a/examples/`，Cargo target 与 ELF 为 `espp4-a-<原名>`；监控示例 target 保持 `p4-monitor` / `spotpear-mini-monitor`，源码分别在 `firmware/espp4-a/examples/monitor.rs` 与 `firmware/spotpear-mini/examples/monitor.rs`，共用 `firmware_common::monitor::run(system, soc, board::dropped_log_frames)`。短别名与选择器见上文。

| 示例（源码原名） | Cargo target / ELF | 用途与状态 |
| --- | --- | --- |
| [`system`（别名）](firmware/espp4-a/examples/monitor.rs) | `p4-monitor` | ESPP4-A 独立无堆监控示例，经 UART0 TX（GPIO37）输出每秒的 CPU、温度、SRAM 与栈采样；入口 `Board::<P4DevKit>::new` 后调用共用 `firmware_common::monitor::run(system, soc, board::dropped_log_frames)`，不启用显示、触控或无线，也不依赖堆。`just p4 check espp4-a system --release` 可单独构建并检查。 |
| [`system`（别名，Mini 默认）](firmware/spotpear-mini/examples/monitor.rs) | `spotpear-mini-monitor` | Spotpear Mini 独立无堆监控示例，入口 `Board::<Mini>::new`，启动记录 PSRAM 后调用同一 `firmware_common::monitor::run(...)`，经 GPIO24/25 USB Serial/JTAG 输出（作 defmt 串口）；默认 `system` 仅面向 v3.x，板载设备未实测。`just p4 check spotpear-mini --release` 检查默认镜像。 |
| `async_probe` | `espp4-a-async_probe` | 用独立中断验证共享截止时间的抢先唤醒与取消，再用每秒心跳和 BOOT 按键验证定时器与 GPIO 唤醒。 |
| `display` | `espp4-a-display` | 4.96 寸 ST7102 配套屏（480×854 RGB565 原生竖屏）的显示硬件验证入口：以 `Psram::new(devices.psram, Default::default())` 配置 PSRAM 并先读回预留的两帧缓冲，再显示白边彩条、渐变和棋盘格，并让底部深色轨道内的白块左右移动。仅验证显示，不含 Slint、堆或触摸驱动。 |
| `math` | `espp4-a-math` | [单精度数学基准](#单精度数学基准)：比较 `libm`、`micromath`、P4 浮点指令和定点正弦查表。 |
| `sdio_probe` | `espp4-a-sdio_probe` | 只读 SDIO 枚举（Slot 1、1 位 400 kHz，CMD0/5/3/7 + CMD52 F0），不切高速/四位、不加载固件、不驱动 GPIO54。独占共享 SDHOST，不可与 TF 卡驱动同时初始化。 |
| `aic8800_probe` | `espp4-a-aic8800_probe` | 自动校验 SDIO 链路并读取 F1 状态。看到提示后按 BOOT，才配置易失传输模式并通过 FIFO 查询 ROM 标识。全程不加载无线固件。 |
| `hci_probe` | `espp4-a-hci_probe` | [实验性蓝牙 HCI 热探测](docs/wireless.md#蓝牙-hci-热探测)，仅探测已运行且空闲的 SDIO 蓝牙组合固件；诊断独占 SDHOST，不进入 `mux`。当前普通 Wi-Fi 固件未启用 HCI，不满足前提；本地检查用 `just p4 check espp4-a hci`。 |
| `ble`（别名） | `espp4-a-ble` | 独立无堆 BLE 中心示例：由 `just p4 ble espp4-a [--peer random:... 或 public:...]` 复位并发送已校验的 UART 请求，**只复位已安装应用，不烧录**；独立示例独占 SDHOST，热接管须预先运行兼容 SDIO 组合固件，当前普通 Wi-Fi 固件未启用 HCI，不满足前提。冷启动需授权 bundle 与已确认基址，也可用 `--app ui` 对默认 UI 冷启动（仅 `Scan`、无 `--peer`，扫描后屏幕操作）。默认被动扫描 5 秒，指定地址时只对匹配的可连接广播短连接，读取 GAP 设备名后断开。**无实板射频或双无线验证，仅虚拟控制器/Bumble 主机联测成功**；详见 [BLE 中心设备](docs/wireless.md#ble-中心设备)，本地检查用 `just p4 check espp4-a ble`。 |
| `ble_virtual`（别名 `ble-virtual`） | `espp4-a-ble_virtual` | BLE 虚拟链路示例：主机栈在 P4，两个控制器和外设在电脑上的 Bumble 内存链路中，仅经 UART0 实时转发 H4，不使用 SDHOST、AIC、系统蓝牙或射频。先 `just p4 flash espp4-a ble-virtual`，再用 `uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a` 复位运行（只复位并先核对已装 ELF，不烧录；首次 `uv` 可能下载依赖）。P4 v3.2 已跑通虚拟扫描、连接、GATT 设备名读取和断开，不能据此认为 AIC 射频可用；本地检查用 `just p4 check espp4-a ble-virtual`。 |
| `combo_virtual`（别名 `combo-virtual`） | `espp4-a-combo_virtual` | 只接管普通 Wi-Fi 热态：实板被动 Wi-Fi 扫描 + 电脑 Bumble 虚拟 BLE，经生产 `mux`，不能当成板载 BLE 射频。先 `just p4 flash espp4-a combo-virtual --release`，再用 `uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a --app combo-virtual --release` 复位运行（只复位并先核对已装 ELF，不烧录；首次 `uv` 可能下载依赖）；详情见[实板 Wi-Fi 与虚拟 BLE 并发](docs/wireless.md#实板-wi-fi-与虚拟-ble-并发)，本地检查用 `just p4 check espp4-a combo-virtual`。 |
| `coprocessor`（别名） | `espp4-a-coprocessor` | 协处理器单板验证：电脑为主机、P4 运行 `firmware-coprocessor` 的 `serve_packets`，经 UART0 验证控制面、数据包回环及队列背压。`--survey` 可追加真实 Wi-Fi 被动扫描，不加载 AIC/C6 自研镜像；本地检查用 `just p4 check espp4-a coprocessor --release`，已在 P4 v3.2 上通过下文的 UART0 联测。 |
| `bt_rom` | `espp4-a-bt_rom` | [ROM 自动复测](docs/wireless.md#bt_rom不断电复测)：只在已选卡且 F1 空闲时执行，启动后无需按键。与冷启动验收分开；本地检查用 `just p4 check espp4-a bt-rom`。 |
| `bt_preflight` | `espp4-a-bt_preflight` | [新枚举冷启动预检](docs/wireless.md#bt_preflight新枚举冷启动预检)：启动后自动执行一次，无需按 BOOT；独占 SDHOST，无热恢复，要求新枚举 1 位 400 kHz。仅做易失 F0/F1 SDIO 传输设置和 FIFO 请求，核对身份、PATCH、CHIP_FLAGS 后只打印 `0x00010170` 原始值，不解引用、不写 RAM、不加载、不发 HCI、不碰 GPIO54。已实板通过新枚举预检，但**不证明真正断电冷启动**；本地检查用 `just p4 check espp4-a bt-preflight`。 |
| `aic8800_boot` | `espp4-a-aic8800_boot` | 原样加载 linux-firmware U02C/D80N 四段固件，支持被动扫描、开放 AP 测试和实验性 WPA2-PSK/CCMP 配网/DHCPv4；普通应用和板端自检使用 `p4_wifi::Wifi::run`，局域网响应器使用 `Wifi::run_raw`；不启用蓝牙或 HCI，不配置 GPIO54 或 eFuse。 |

选硬件示例用 `just p4 run espp4-a <选择器>`（如 `just p4 run espp4-a async`），无需切换 feature。`cargo run` 的裸机 runner 为 `just p4 check --elf`，只复用镜像检查，**不会烧录**。烧录仍须显式运行 `just p4 run <板型> [应用]` 或 `just p4 flash <板型> [应用]`。多设备场景优先使用这些带板名的命令，以校验本机绑定 MAC。`esp-hal/unstable` 用于访问 SDMMC 等 API，不要求 nightly。

### 运行协处理器验证 coprocessor

先完成[安全前置](#安全前置确认版本备份和分区兼容)并备份、核对芯片 revision。电脑是主机，P4 运行协处理器服务：主机经 UART0 发送 64 字节原始控制帧，固件以 defmt 输出 `Ready` 事件和响应，主机自动验证版本协商、状态与 CRC32；无需按键。新版主机不再识别旧的文本启动提示，需同步更新示例。默认不选通无线模块。`--survey` 仅用于板载 AIC 已运行普通 Wi-Fi 固件的热态（例如从默认 UI 联网后保持供电切换示例），不加载固件、不连接 AP、不读取保存的凭据。

```sh
just p4 check espp4-a coprocessor --release        # 只检查本地 ELF，不打开串口
just p4 flash espp4-a coprocessor --release        # 备份并核对 revision 后烧录示例
just p4 coprocessor espp4-a --release              # 校验已安装镜像后复位联测，不烧录
just p4 coprocessor espp4-a --release --survey     # 可选：追加一次热态 Wi-Fi 信道统计
just p4 flash espp4-a --release                    # 恢复默认 UI
```

ESP32-P4 v3.2 实测：普通和 `--survey` 两种联测均通过。设备拒绝不兼容的版本和能力后，无需复位即协商成功（固件 0.1.0、服务版本 1、支持能力 `0x0f`）。两组 CRC32 分别为 `0xcbf43926` 和 `0xa984a67e`。1、129、1514、1536 字节的数据包按 FIFO 原样回传，队满时拒绝第五个包并仍能查询状态，排空后窗口恢复。`--survey` 一次收到 38 条 Wi-Fi 扫描报告（非去重 AP 数）。自研服务运行在 P4，AIC 使用原有 Wi-Fi 固件；这不是 AIC 原生代码或 BLE 射频验证。

移植时，主控用 `coprocessor::Client::connect` 接收启动事件，从端入口向 [`serve_packets`](firmware/coprocessor/src/packets.rs) 提供 `BulkLink`、单调毫秒时钟、固定缓冲池与包处理器；仅需控制功能时使用 `serve`。帧格式、能力位、统计口径与会话恢复见[自研协处理器控制协议](docs/coprocessor.md)。

### 单精度数学基准

完成[安全前置](#安全前置确认版本备份和分区兼容)后运行。示例只使用串口，不启动 UI 和 DFS；结束时不会自动切回默认应用。

```sh
just p4 check espp4-a math --release
just p4 run espp4-a math --release --capture-ms 6000 --expect 'math: done'
just p4 test espp4-a math --release                 # 先复位进 ROM 核对，通过后验收，不烧录
just p4 run espp4-a --release --capture-ms 10000 --expect 'UI: Slint ready'  # 恢复默认 UI
```

该目标用元数据声明 `pass = ["math: done"]`、`timeout_ms = 6000`；`just p4 test` 按完整可见选择器精确匹配 defmt 消息，允许乱序、出现错误优先判失败。

[示例](firmware/espp4-a/examples/math.rs)用 `mcycle` 计时，预热后取 9 批的中位数，每批 1024 个输入。`cycles` 是每次运算的原始周期数，包含循环、间接调用和结果消费（`identity` 对照）；`max_abs` 和 `different` 分别是相对同输入 `libm` 结果的最大绝对差和数值不同的样本数，均在计时外计算。它们不是全域误差界，也不是 UI 帧率。

ESP32-P4 v3.2、200 MHz、release 实测（周期/次，`identity` 18.0）：

| 运算与输入 | `libm` | `micromath` | P4 FPU / 定点查表 |
| --- | ---: | ---: | ---: |
| `sqrt`，0 到 2 | 79.7 | 29.0 | 37.0（`fsqrt.s`） |
| `sin`，0 到 2π | 1363.6 | 94.0 | 72.0（256 项、512 B，定点线性插值） |
| `floor`，有符号屏幕坐标 | 40.8 | 44.2 | 25.0（`fcvt.w.s rdn`） |
| `round`，同上，含半像素及相邻浮点数 | 45.1 | 35.0 | 24.0（`fcvt.w.s rmm`） |

三项 FPU 运算在这些样本上与 `libm` 数值一致；取整经 `i32` 转换，只适用于范围内的有限坐标。`micromath` 的 `round` 有两个样本相差 1，`sqrt` 最大绝对差约 0.0858。单周期 `sin` 最大绝对差分别约为 0.00109（`micromath`）和 0.000081（查表，已计入弧度到相位的转换）。默认 UI 保持 Slint 的 `libm` 配置。

### 验证 ST7102 显示

`just p4 check espp4-a display --release` 只检查本地镜像。完成[安全前置](#安全前置确认版本备份和分区兼容)后，用 `just p4 run espp4-a display --release` 烧录并监视。启动时确认 VDMA 开始读帧并观察到新的 VSYNC 后，驱动才点亮背光。

- `LCD: PSRAM readback OK` 只覆盖两帧预留内存。
- `CommitTimeout` 表示未确认 VDMA 读帧，`VsyncTimeout` 表示未确认新的 VSYNC。两项各限时 150 ms，超时日志附带当时采到的错误状态。
- `LCD: startup` 和 `LCD: static scan` 分别报告开背光时和静态显示 500 ms 后采到的异常。
- `LCD: 60 flips OK` 表示本组 60 次换帧已确认且采样正常，不代表此前无故障。`faulty samples` 是本组异常采样数，不是硬件错误次数。

仍须目视确认四边、颜色、渐变、棋盘格和底部白块的运动。接线和时序来源见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)。

### 启动异步任务与验证唤醒

`async_probe`、`display`、`aic8800_probe`、`aic8800_boot`、`hci_probe`、`ble`、`ble_virtual`、`combo_virtual`、`coprocessor`、`bt_preflight` 和 `bt_rom` 直接使用 [`p4_system::runtime`](crates/platform/p4-system/src/runtime.rs)（其下为 [`p4-runtime::executor`](crates/platform/p4-runtime/src/executor.rs) 的无 HAL Embassy 执行器；v3 路径只运行启动核）。默认应用 `beat` 的固件入口也通过 [`firmware/espp4-a/src/device.rs`](firmware/espp4-a/src/device.rs) 调度 UI 与单个 [`radio::task`](firmware/espp4-a/src/radio.rs)；SDHOST 在进入执行器前同步创建、内嵌 Wi-Fi U02C 固件也在启动期校验，`radio::Resources` 预留单一 142336 字节 workspace。Wi-Fi/蓝牙启动路径与 `mux` 组合条件见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)和[无线模块参考](docs/wireless.md)；当前普通 Wi-Fi 固件未启用 HCI，不构成实板双无线验证。`sdio_probe` 仍同步阻塞运行。以 [`aic8800_probe`](firmware/espp4-a/examples/aic8800_probe.rs) 为例，先完成阻塞式硬件初始化，再把解构得到的 `soc.runtime` 所有权交给运行时：

```rust
use p4_system::runtime;

runtime::run(soc.runtime, |spawner, timers| {
    spawner.spawn(probe(host, timers, devices.boot).expect("probe already spawned"));
})
```

任务用 `#[embassy_executor::task]` 声明。`p4_system::runtime` 的 `run`、`run_with_idle_hook` 和 `run_with_hook` 向 `init` 提供 `Spawner` 与 `Timers`，`start_time` 启动共享时间服务，`OneShot`/`Timers` 提供 v3 HAL 定时器；`init` 返回前只登记任务，返回后前台循环才开始轮询。`soc.runtime` 交出 `TIMG0` 与 `TIMG1`。默认 `beat` 通过 `System::run` 自动启动单个前台定时服务任务，只用一个 `TIMG0` timer0 按 Embassy 集成任务队列的最早截止时间唤醒，`Delay`/`Timer` 共享该时间驱动（`p4_system::time` 等外部接口不变）；`TIMG0` timer1 与 `TIMG1` 未用。默认 `beat` 的 `radio` 任务也经共享 `Delay` 提供 SDIO 定时；SDIO 驱动接收 `embedded_hal_async::delay::DelayNs` 的延时与超时，示例保留独占定时器。`async_probe` 额外使用 timer1 在自检中产生独立中断，心跳和按键消抖都走共享队列。需要独占定时器的其他示例可用 `timers.into_one_shots()`。

[`p4-runtime`](crates/platform/p4-runtime/src/executor.rs) 的 `executor.rs` 提供两代共享、独立于 HAL 的逐核执行器：`Hart::Boot`/`Hart::Worker` 各有独立 Embassy `raw::Executor`、`run_on` 前台轮询和 WFI 计时，平台注入 `__pender` 路由、睡前准备和等待函数；v3 只运行启动核。本核唤醒只设置原子 pending 标记，跨核唤醒还发送 IPI。主循环在仅屏蔽 MIE 的短区内复查 pending 后执行 `WFI`（已使能的中断仍可唤醒），避免在休眠前丢失唤醒，并累计 `WFI` 的空闲微秒；中断处理不属于空闲，也不轮询执行器或操作线程本地 UI 状态。v1.3 Mini 可选经 `Startup::start_worker()` 取得 `SendSpawner` 启动 worker：boot/worker 栈为 16/4 KiB，两核各有独立 CLIC 和执行器，共享 Embassy 时间队列与启动核上的单个 SYSTIMER comparator，通过双向 IPI 唤醒，仅启动核操控 DMA、USB 和动态调频。v3 的 HAL 定时器、alarm 任务与 `run`/`run_with_idle_hook`/`run_with_hook`、`start_time`、`Timers`、`OneShot` 入口在 [`p4_system::runtime`](crates/platform/p4-system/src/runtime.rs)（[`runtime/alarm.rs`](crates/platform/p4-system/src/runtime/alarm.rs)）；v1.3 的 PAC 驱动、时钟、中断、SYSTIMER 计时、片上自检、PSRAM 初始化与 AXI DMA 内存拷贝在 [`p4-v1`](crates/platform/p4-v1/)，固件保留启动、任务和 USB 诊断协议。任务在主循环中协作运行，勿直接执行阻塞式 SDIO 探测或长计算。

默认 `beat` 通过 `run_with_hook` 在每次轮询完成和 `WFI` 返回后调用 `power.service()`。即使任务持续自唤醒、执行器不进入 `WFI`，也能根据负载调频。这个前台钩子不抢占任务，不增加定时器或唤醒。

运行 `async_probe`（target/ELF `espp4-a-async_probe`）时，先应看到 `ASYNC: shared deadlines passed`，之后每秒收到一次 `ASYNC: heartbeat`。`idle_returns` 统计两次心跳之间等待指令返回的次数，首条可能为 0，空闲时应维持较小的值，不代表功耗。长按 BOOT 不应中断心跳；按下、松开各应报告一次，GPIO 中断后用定时器等待 30 ms 再复核电平。

### 运行 Slint 节奏应用 beat

`just p4 check espp4-a --release` 只构建并检查本地 ELF，不打开串口；完成[安全前置](#安全前置确认版本备份和分区兼容)后，用 `just p4 run espp4-a --release` 烧录并监视。正常启动应看到 `UI: Slint ready`，屏幕在 480×854 RGB565 原生竖屏上开机进入系统概览主页；在应用列表点击 `Pulse / 08` 或在主页按 BOOT 进入 8 步 × 4 轨视觉音序器：

- 系统概览主页为中文界面，随每秒采样刷新、返回主页时刷新（采样与显示有延迟）。负载为启动核采样窗口内总非 WFI 时间占比（含中断等，不是双核占用），并显示主频、24 s 历史（Pulse 期间也记录）、芯片温度、运行时长及内存与任务数据。`界面`/`触控`/`定时`/`按键`/`采样`/`无线`分别为 UI、触控、前景定时服务、BOOT、采样与 radio 任务每次 poll 的墙钟耗时累计/窗口（含打断时的 ISR，不等于总负载）。`SRAM 静态预留` 为链接可用区（不含 cache/ROM 预留）扣除栈，含全局堆预留，不可与全局堆相加；`栈采样` 为 SP 瞬时值，非高水位。`全局堆` 仍为 128 KiB 全局应用分配器 `HEAP.used()` 与上限，统计全部客户端，不代表全部片内 SRAM；`PSRAM 预留` 仍为启动期成功预留总量与 HAL 物理容量之比，含 HAL 已占、对齐填充和所有成功预留，不是实时读写量、堆或未预留区域的使用量。温度使用 esp-hal TSENS 默认 -10..80 °C 工厂校准范围，是芯片温度而非环境温度，异常或超范围显示 `--`。
- 点击或拖动主页的 `屏幕亮度` 滑块，直接调节屏幕背光（5–100%，默认 60%）。切换到 Pulse 后保持亮度；变化稳定 2 秒后保存，重启恢复上次值，相同值不重复写入。设置存于默认布局中 factory 尾后未分区的 `0xfb0000..0xfc0000`（64 KiB），不写分区表或 NVS；64 字节日志兼容仅亮度（v1）与亮度加 40 字节 AES-256-KW 封装 PMK（v2），不保存 SSID、明文密码或明文 PMK；启动只读扫描，陌生数据时禁写，双区 CRC 加最终提交字，掉电未提交回退上一值。更换布局、整片擦除或对该区其他写入前备份，详见[板级资源](docs/board.md#亮度设置持久化)。
- 主页右滑或点底部横条进入独立的纵向应用列表；应用列表左滑、点底部横条或按 BOOT 返回主页，点击 `Pulse / 08`、`Wi-Fi` 或 `蓝牙 BLE` 打开应用，返回时回到列表。主页按 BOOT 直接打开 Pulse / 08，返回时回到主页。Wi-Fi 图标带斜线表示未连接，黄色表示正在操作，绿色表示已获得 IPv4 地址；蓝牙 BLE 图标黄色表示操作中/不可用、绿色表示已连接、红色表示失败或失联。
- 在应用列表点击 `Wi-Fi` 卡片打开面板，上下滑动浏览网络，列表图标表示信号强弱；默认应用启动期同步创建 SDHOST 并校验内嵌 Wi-Fi U02C；UI 首帧后 5 秒内先打开的 Wi-Fi/蓝牙应用（或用 `just p4 ble ... --app ui` 显式请求或串口请求）决定启动路径。经 HCI 确认的兼容组合固件由 `radio::task` 内的 `mux` 以两个虚拟端口并发运行 Wi-Fi 与 BLE（仍共用单一 SDHOST，物理传输逐一串行），否则只走 Wi-Fi 单路径；当前普通 Wi-Fi 固件未启用 HCI，不支持实板双无线。仅支持 2.4 GHz 信道 1–11 被动扫描，最多 24 项按原始 SSID 与安全类型去重并按信号强度排序。选择条目后按该 BSSID 关联：WPA2-PSK/CCMP 用屏幕键盘输入 8–63 个可打印 ASCII 字符，开放网络需二次确认且不记忆；连接后显示 DHCP 地址，可手动断开。
- 有已记住网络且凭据封装可用、5 秒内未被先选时，自动被动扫描最多 24 个候选，找到可解封的匹配 WPA2 网络才重连一次，失败或未找到不循环；无可用记忆则一直等首次点击。只有最近一次手动 WPA2-PSK 连接成功并取得 DHCP 后才保存一个网络，重输密码成功会覆盖旧记录；失联不循环重连，手动断开保留已记住网络，忘记网络不影响当前连接，逻辑删除追加记录而非物理擦除。凭据保存依赖 `soc.sha`，并通过 P4 ROM 现有 KEY5 读写保护及 `HMAC_UP` 用途（域标记 + 设备 MAC + 原始 SSID 派生 AES-256-KW 包装密钥），不改 eFuse；用途/保护不符或初始化失败时仅支持手动连接且不写凭据。未启用安全启动时无法防恶意固件或回滚。日志不输出 SSID 或密码；动态 SSID 的中文字符可能缺字。面板内 BOOT 为返回（详情先回候选列表，再回应用列表）。默认 `beat` 也嵌入 Wi-Fi U02C 固件，需 `AIC8800_FIRMWARE_DIR`（Nix 环境已提供）；再分发须附 `LICENSE.aic`，见[无线模块参考](docs/wireless.md#固件来源与获取)。
- 应用列表的 `蓝牙 BLE` 应用打开（未就绪或为空）或点“重新搜索”时发起约 5 秒被动扫描，最多 24 条，按地址+类型去重，优先可连接、再按 RSSI；按完成扫描的索引建立单连接，可手动断开，对端失联后停止并提示重扫。返回或 BOOT 只收起面板，不主动掉线；无配对、绑定、记忆或经典蓝牙，名称来自广播。点击蓝牙在经 HCI 确认的兼容组合固件上会与 Wi-Fi 通过 `mux` 的两个虚拟端口并发共用同一 SDIO（物理传输逐一串行），热态只尝试接管已运行且空闲的兼容 SDIO combo；当前板普通 Wi-Fi 固件未启用 HCI，不支持该路径，若显示“当前固件未启用 BLE”，仍可点 Wi-Fi，其他错误不回退；默认 UI 不下载或内嵌蓝牙补丁，也无实板双无线验证。冷启动需授权 bundle 与已确认基址，命令见[主机工具](#主机工具-tools-p4)及[蓝牙 BLE 应用](docs/wireless.md#默认应用-beat-的蓝牙-ble-应用)（`--release` 须匹配已安装 UI，仅支持 `Scan`、不支持 `--peer`，工具校验镜像后复位、不烧录）；热态也可用 `just p4 ble espp4-a --app ui --release` 显式选 BLE。
- Pulse 内按 BOOT 切换播放/暂停（同时取消进行中的触摸手势），右上返回来源页面（应用列表或主页）；返回保留播放状态、节拍和编辑，主页与应用列表期间不推进节拍。
- 点击或横向拖动音序格补格，点击左侧轨道按钮切换静音；静音状态为全局共享，不随预设切换。
- 3 组预设（`Metro`、`Disco`、`Orbit`）各自在内存中保留编辑；`清空` 只清空当前预设的 32 格，`重置` 只恢复当前预设的格子，不影响其他预设。
- 60–180 BPM 可用滑块或 `-`/`+` 调整；点击播放/暂停按钮或按 BOOT 切换播放/暂停。
- 仅提供视觉体验，**无音频输出**；编辑、静音和播放状态只在 RAM 中，**不保存到 Flash**，复位后回到内置预设。

板级与渲染说明：

- 默认 `beat` 以 200 MHz 启动，CPU 在 **90–400 MHz** 间按 **10 MHz** 步进调频，共 32 档。主页显示最近一次采样时硬件生效的主频。
- [调频策略](crates/platform/power-management/src/lib.rs)统计整个启动核的非 WFI 时间，不依赖 UI 刷新。短窗口（至少 100 ms）负载达到 80% 时快速升频；长窗口（至少 750 ms）平均负载在 55%–65% 时保持。需要调整时按 `当前频率 × 负载 / 60%` 向上取整至 10 MHz，允许跨档。
- UI 只请求最低主频：有效触控或 Pulse 多指编辑时 400 MHz，Pulse 持续播放时 200 MHz。多个请求取最高值；面板启动、画布复制或触控读取期间暂缓切换。请求释放后由负载决定何时降频。
- CPU 使用分数分频，PSRAM 固定为 80 MHz。下限选 90 MHz 是为了给 AXI 留余量，不必为 50 MHz 的低档再降低 PSRAM 带宽。调频不改电压和显示时钟，不能据此推算功耗。总线分频、时钟锁与 HAL 限制见[板级时钟配置](docs/board.md#动态调频)。
- [`device.rs`](firmware/espp4-a/src/device.rs) 负责板启动、硬件采样、任务与事件队列实例、堆/PSRAM 预留及链接策略；[`radio.rs`](firmware/espp4-a/src/radio.rs) 单任务通过唯一 `p4_wifi::sdio::WirelessHost` 持有 SDHOST，按先打开的 Wi-Fi/蓝牙应用或串口请求选择启动路径（有可解封记忆且未被先选时 5 秒后默认自动重连 Wi-Fi 一次）；只有经 HCI 确认的兼容组合固件（包括显式冷启动）才在 `mux::run` 中以两个虚拟端口并发运行 [`wifi.rs`](firmware/espp4-a/src/wifi.rs) 与 [`ble.rs`](firmware/espp4-a/src/ble.rs) 的协议（物理 SDIO 传输逐一串行）。默认 `beat` 预留单一 142336 字节 radio workspace（`max(BUNDLE_SIZE=105700, mux::WORKSPACE_BYTES=142336)`，冷启动接收 bundle 后复用为 mux 两虚拟端口缓冲，不复制第二份）及 32 KiB PSRAM BLE 异步状态，`RxBuffer` 与 `network::Buffers` 也从 PSRAM 独立预留，均不占堆；当前普通 Wi-Fi 固件未启用 HCI，不能据此认为实板双无线可用。启动路径与诊断资源边界见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)与[无线模块参考](docs/wireless.md)。应用逻辑来自 [`crates/ui/demo-ui`](crates/ui/demo-ui/src/lib.rs)，`App::tick(&EVENTS, view, now_ms)` 消费事件并刷新主页与无线状态；界面按 480×854 布局（主页、应用列表、Pulse 与无线面板同时支持 480×800，无线面板底部锚定到较短窗口），Slint 1.19 使用 `unsafe-single-threaded` 和软件渲染器，只有启动核上的 UI 任务操作 Slint。
- 画布复用、`Scene`/Strip 缓存、`Display::next_frame`/`Frame` 生命周期、PPA/DMA2D 与 Slint 绘制适配、`RenderCache` 降级顺序、逐帧统计口径及堆/PSRAM 预留（含 128 KiB 堆上限、96 KiB 栈下限与 `ram-hot.x` 选择器）见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)。首帧和小块复制保持同步，大块复制通过中断等待让出任务；失败回退 CPU，统计值不代表面板刷新率或功耗。
- UI 启用 UART0 TX 缓冲日志：512 B 无堆队列以 `esp-log` 一帧 `flush` 为提交边界，空间不足时回滚丢弃整条新帧并计数，可用 `board::dropped_log_frames()` 查询。UART0 中断保留用于 TX FIFO 续发，RX 仍为同步 `try_read`，不能改为异步 RX；硬件示例和 panic 保持同步输出。
- Nix 开发环境设置 `SLINT_DEFAULT_FONT`（DejaVu Sans）与 `SLINT_FONT_PATH`（Source Han Sans SC），构建只内嵌界面所用字形子集；字体许可与改名说明见 [`crates/ui/demo-ui/SourceHanSansSC-OFL.txt`](crates/ui/demo-ui/SourceHanSansSC-OFL.txt)。
- 触控由独立异步任务在面板启动后读取（空闲 16 ms、跟踪含多指 8 ms，单次读取 25 ms 超时或出错时取消手势并 1 s 后重试）；BOOT 由独立任务按 25 ms 消抖。触控与 BOOT 事件经无堆、容量 16 条的有界队列按序交给 UI，相邻同指移动可合并，但不跨按下、释放、取消和按键；Pulse 网格一轨一指可跨列编辑，其他控件只接受单指。`UI: touch online` 只表示控制器已响应，仍须实板确认方向、点击与多指行为；轮询间隔、绘制互斥与接线来源见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)。

## 本地验证

`just check` 一次执行格式检查、裸机构建、发布构建、主机测试和两端 Clippy；主机测试覆盖 `justfile` 中 `host_libs` 列出的库（包括 `firmware-spotpear-mini` 的纯逻辑、`panel-profiles` 和 `slint-window`）及主机工具 `p4`、`pcb-bridge`，`just test` 复用同一列表；Bumble 联测默认跳过，运行方式见[无线参考](docs/wireless.md#ble-中心设备)。单板构建与检查用 `just p4 build <板型> [应用]` 或 `just p4 check <板型> [应用]`，`just p4 check --elf PATH` 检查指定本地镜像。工程级命令如下：

```sh
just build                # 构建裸机工作区、固件及示例；单板应用用 just p4 build espp4-a [应用]
just release              # 发布版固件、示例和主机工具
just fmt                  # 格式化源码，会修改文件
just lint                 # 裸机和主机 Clippy
just check                # 完整本地验证
just test [过滤器...]      # 主机测试，支持 cargo test 过滤器
cargo test --locked -p p4 --target host-tuple   # 单包主机测试示例
cargo test --locked -p board -p board-core --target host-tuple   # 板级接口与板型主机测试
cargo test --locked -p p4-runtime --target host-tuple   # PSRAM 预留等主机测试
```

以上只验证编译、主机测试和静态检查，不能替代实板验证。PPA/DMA2D 和渲染缓存的实板检查范围见[板级资源](docs/board.md#espp4-a-的-io-与共享资源)。需要烧录或访问串口的步骤见上文及无线参考。下载命令的说明仅描述用法与行为，不代表性能或实板验证结论。

以下为旧版记录（迁移前的命令未含板名 `espp4-a`，示例 ELF 也未使用 `espp4-a-` 前缀，后续才迁移至 `p4` 命令）：ESP32-P4 v3.2 上已通过旧版 `net` 和 3 轮 `stress`。一次 30 轮实测连续通过前 21 轮，第 22 轮 HTTP 未取得状态码；尚未验证完整 30 轮。详见[无线模块参考的验证状态汇总](docs/wireless.md#验证状态汇总)。
