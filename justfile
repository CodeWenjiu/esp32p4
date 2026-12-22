set positional-arguments

tool := 'cargo run --quiet --release --locked -p p4 --target host-tuple --'
host := '--locked --target host-tuple -p bluetooth -p board -p board-core -p coprocessor -p demo-ui -p display -p firmware-common -p firmware-coprocessor -p network -p power-management -p ram-hot -p settings -p slint-backend -p touch -p wireless -p p4'
firmware := '--locked --workspace --exclude p4'

[private]
_default:
    @just --list

# 列出板型、应用和别名
[no-cd]
boards *args:
    @{{ tool }} "$0" "$@"

# 枚举串口；--identify 会复位指定设备
[no-cd]
devices *args:
    @{{ tool }} "$0" "$@"

# 更换板卡时清除本机 MAC 绑定
[no-cd]
unbind *args:
    @{{ tool }} "$0" "$@"

# 烧录并监视：just run espp4-a [应用]
[no-cd]
run *args:
    @{{ tool }} "$0" "$@"

# 烧录后退出：just flash espp4-a [应用]
[no-cd]
flash *args:
    @{{ tool }} "$0" "$@"

# 复位并检查设备，不烧录
[no-cd]
probe *args:
    @{{ tool }} "$0" "$@"

# 只监听 defmt 日志，不请求复位
[no-cd]
monitor *args:
    @{{ tool }} "$0" "$@"

# 复位并配网：just wifi espp4-a [SSID]
[no-cd]
wifi *args:
    @{{ tool }} "$0" "$@"

# 复位并测试网络：just net espp4-a [SSID] [选项]
[no-cd]
net *args:
    @{{ tool }} "$0" "$@"

# 复位并诊断 SDIO：just sdio espp4-a reset|timing
[no-cd]
sdio *args:
    @{{ tool }} "$0" "$@"

# 构建裸机工作区及示例；指定板型时只构建所选应用
[no-cd]
build *args:
    @if [ "$#" -eq 0 ]; then just _build; else {{ tool }} "$0" "$@"; fi

[private]
_build:
    cargo build {{ firmware }} --lib --bins --examples

# 构建发布版固件、示例和主机工具
release:
    cargo build {{ firmware }} --release --bins --examples
    cargo build --release --locked -p p4 --target host-tuple

# 格式化 Rust 源码和 justfile
fmt:
    just --fmt
    cargo fmt --all

# 主机测试，可追加测试过滤条件
test *args:
    cargo test {{ host }} "$@"

# 检查裸机及主机代码，警告视作错误
lint:
    cargo clippy {{ firmware }} --bins --lib --examples -- -D warnings
    cargo clippy {{ host }} --all-targets -- -D warnings

# 完整本地验证；指定板型或 --elf 时只检查本地镜像
[no-cd]
check *args:
    @if [ "$#" -eq 0 ]; then just _check; else {{ tool }} "$0" "$@"; fi

[private]
_check: _format _build release test lint

[private]
_format:
    just --fmt --check
    cargo fmt --all -- --check
