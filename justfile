set positional-arguments

profile := 'debug'
sdio := '20'
target_app := 'firmware'
wireless_app := 'wifi'
project_script := 'scripts/project.nu'

[private]
_default:
    @just --list

# 通用应用入口：应用可写 firmware、example:名称、bin:名称，或现有短别名。
# 例如：just app probe example:aic8800_boot --capture-ms=5000
app *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} app "$@"

# 编译指定应用；省略应用时编译 firmware。
build *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} build "$@"

# 编译所有示例
examples:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} examples

# 构建发布版固件、示例和主机工具
release:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} release

# 格式化 Rust 源码和 justfile
fmt:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} fmt

# 检查裸机及主机代码，警告视作错误
lint:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} lint

# 主机测试：全部或指定包，可追加测试过滤条件
test *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} test "$@"

# 完整本地验证，不访问设备、不修改源码
check:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} check

# 编译并检查本地镜像，不打开串口
elf *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} elf "$@"

# 烧录并复位，不启动监视器
flash *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} flash "$@"

# 烧录并监视；给定毫秒数后限时采集，可等待指定日志
run *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} run "$@"

# 仅读取运行中板卡的日志，使用已有 ELF，不请求复位
monitor *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} monitor "$@"

# 复位并校验芯片和分区，不烧录；可追加采集时长和期望日志
probe *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} probe "$@"

# 复位并配网；省略密码时隐藏输入。用 wireless_app=... 选择承载应用。
wifi *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} wifi "$@"

# 板端 HTTP 下载测速（默认 5 MiB），用 sdio=40 测试高速模式
download *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} download "$@"

# 板端自检：网关 ARP/Ping、DNS、HTTP、UDP/NTP，电脑只用串口
net *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} net "$@"

# Linux 同一局域网双向检查：ARP / Ping / UDP / TCP
lan *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} lan "$@"

# Linux 同一局域网吞吐基准：UDP / TCP 往返 1–30 轮
bench *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} bench "$@"

# 板端多轮压力自检：网关、DNS、HTTP 和 NTP 全部通过才输出 PASS
stress *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} stress "$@"

# 复位 P4、重启 SDIO F1 并检查 FullMAC，会中断无线连接
reset-sdio *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} reset-sdio "$@"

# 复位并被动扫描，验证 SDIO 大块接收：MHz、相位、模块分频，不配网
sdio-timing *args:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} sdio-timing "$@"

# 按需获取并运行独立 espflash CLI，确认芯片版本
board-info:
    @nu {{ quote(project_script) }} {{ quote(profile) }} {{ quote(sdio) }} {{ quote(target_app) }} {{ quote(wireless_app) }} board-info
