set positional-arguments

profile := 'debug'
sdio := '20'
release_flag := if profile == 'release' { '--release' } else if profile == 'debug' { '' } else { error('profile must be debug or release') }
out := env('CARGO_TARGET_DIR', 'target') / 'riscv32imafc-unknown-none-elf' / profile
wifi_elf := out / 'examples/aic8800_boot'
ssid_default := env('WIFI_SSID', '')
host := '-p network -p wireless -p p4flash --target host-tuple'

[private]
_default:
    @just --list

# 编译默认固件或示例：async / sdio / aic / wifi，也接受示例全名
build app='firmware': (_app 'build' app)

# 编译所有示例
examples:
    cargo build --locked {{ release_flag }} --examples

# 构建发布版固件、示例和主机工具
release:
    cargo build --release --locked --bin firmware --examples
    cargo build --release --locked -p p4flash --target host-tuple

# 格式化 Rust 源码和 justfile
fmt:
    just --fmt
    cargo fmt --all

# 检查裸机及主机代码，警告视作错误
lint:
    cargo clippy --locked --workspace --exclude p4flash --bins --lib --examples -- -D warnings
    cargo clippy --locked {{ host }} --all-targets -- -D warnings

# 主机测试：全部或指定包，可追加测试过滤条件
test package='all' *args:
    shift; cargo test --locked {{ if package == 'all' { host } else { '-p ' + quote(package) + ' --target host-tuple' } }} "$@"

# 完整本地验证，不访问设备、不修改源码
check: _format _workspace examples release test lint

_format:
    just --fmt --check
    cargo fmt --all -- --check

_workspace:
    cargo build --locked --workspace --exclude p4flash

# 编译并检查本地镜像，不打开串口
elf app='firmware': (build app) (_app 'check' app)

# 复位并查询芯片版本（按需获取 espflash）
board-info:
    nix shell nixpkgs#espflash -c espflash board-info

# 烧录并复位，不启动监视器
flash app='firmware': (_app 'flash' app)

# 烧录并监视；给定毫秒数后限时采集，可等待指定日志
run app='firmware' ms='' expect='': (_app 'run' app ms expect)

# 仅读取运行中板卡的日志，使用已有 ELF，不请求复位
monitor app='firmware' ms='15000' expect='': (_app 'monitor' app ms expect)

# 复位并校验芯片和分区，不烧录；可追加采集时长和期望日志
probe app='firmware' ms='' expect='': (_app 'probe' app ms expect)

# 复位并配网；省略密码时隐藏输入
wifi ssid=ssid_default password='' ms='30000': (_wifi ssid password ms '20')

# 板端 HTTP 下载测速（默认 5 MiB），用 sdio=40 测试高速模式
download ssid=ssid_default password='' url='http://speed.cloudflare.com/__down?bytes=5242880' ms='180000': (_wifi ssid password ms sdio '--download' url)

# 板端自检：网关 ARP/Ping、DNS、HTTP、UDP/NTP，电脑只用串口
net ssid=ssid_default password='' http='example.com' ntp='time.cloudflare.com' ms='90000': (_wifi ssid password ms sdio '--self-check' ('--http-host=' + http) ('--ntp-host=' + ntp))

# Linux 同一局域网双向检查：ARP / Ping / UDP / TCP
lan ssid=ssid_default password='' rounds='5' ms='45000': (_wifi ssid password ms '20' '--net-check' rounds)

# Linux 同一局域网吞吐基准：UDP / TCP 往返 1–30 轮
bench ssid=ssid_default password='' rounds='10' ms='45000': (_wifi ssid password ms '20' '--bench' rounds)

# 板端多轮压力自检：网关、DNS、HTTP 和 NTP 全部通过才输出 PASS
stress ssid=ssid_default password='' rounds='3' http='example.com' ntp='time.cloudflare.com' ms='': (_wifi ssid password if ms == '' { shell('expr 60000 + 60000 \* "$1"', rounds) } else { ms } sdio '--self-check' ('--stress=' + rounds) ('--http-host=' + http) ('--ntp-host=' + ntp))

_wifi ssid password ms rate *options:
    @{{ assert(ssid != '', '请指定网络名称或设置 WIFI_SSID') }}
    @shift 4; cargo --quiet p4flash probe {{ quote(wifi_elf) }} --wifi-ssid={{ quote(ssid) }} --capture-ms={{ quote(ms) }} {{ if password == '' { '' } else { '--wifi-password=' + quote(password) } }} {{ if rate == '20' { '' } else if rate == '40' { '--sdio-high-speed' } else { error('sdio must be 20 or 40') } }} "$@"

# 复位 P4、重启 SDIO F1 并检查 FullMAC，会中断无线连接
reset-sdio ms='15000':
    cargo p4flash probe {{ quote(wifi_elf) }} --reset-sdio --capture-ms={{ quote(ms) }}

# 复位并被动扫描，验证 SDIO 大块接收：MHz、相位、模块分频，不配网
sdio-timing mhz='40' phase='' divider='4' ms='30000':
    cargo p4flash probe {{ quote(wifi_elf) }} --sdio-timing={{ quote(mhz) }} {{ if phase == '' { '' } else { '--sdio-phase=' + quote(phase) } }} --sdio-divider={{ quote(divider) }} --capture-ms={{ quote(ms) }}

# Keep Cargo's runner responsible for flashing. Other actions use the exact
# existing ELF, so a rebuild cannot silently change the defmt dictionary.
_app action app ms='' expect='':
    #!/bin/sh
    set -eu
    case "$2" in
        async) name=async_probe ;;
        sdio)  name=sdio_probe ;;
        aic)   name=aic8800_probe ;;
        wifi)  name=aic8800_boot ;;
        ''|*[!a-zA-Z0-9_-]*) echo 'Invalid application name' >&2; exit 2 ;;
        *) name=$2 ;;
    esac
    if [ "$name" = firmware ]; then
        kind=--bin
        elf={{ quote(out) }}/firmware
    else
        kind=--example
        elf={{ quote(out) }}/examples/"$name"
    fi
    action=$1
    ms=$3
    expect=$4
    set --
    if [ -n "$ms" ]; then set -- --capture-ms="$ms"; fi
    if [ -n "$expect" ]; then set -- "$@" --expect="$expect"; fi
    case "$action" in
        build) cargo build --locked {{ release_flag }} "$kind" "$name" ;;
        flash) cargo run --locked {{ release_flag }} "$kind" "$name" -- --no-monitor ;;
        run)   cargo run --locked {{ release_flag }} "$kind" "$name" -- "$@" ;;
        check|probe|monitor) cargo p4flash "$action" "$elf" "$@" ;;
        *) exit 2 ;;
    esac
