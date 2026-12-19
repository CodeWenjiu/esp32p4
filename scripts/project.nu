const TARGET = 'riscv32imafc-unknown-none-elf'
const DEFAULT_HTTP = 'example.com'
const DEFAULT_NTP = 'time.cloudflare.com'
const DEFAULT_DOWNLOAD = 'http://speed.cloudflare.com/__down?bytes=5242880'

# Stop with a short user-facing error. External commands still propagate their
# own exit status through Nushell.
def fail [message: string] {
    error make $message
}

def value-at [values, index: int, fallback: string] {
    if (($values | length) > $index) {
        $values | get $index
    } else {
        $fallback
    }
}

def target-dir [profile: string] {
    let root = ($env.CARGO_TARGET_DIR? | default 'target')
    [$root $TARGET $profile] | path join
}

def profile-args [profile: string] {
    match $profile {
        'debug' => []
        'release' => ['--release']
        _ => (fail $'profile must be debug or release: ($profile)')
    }
}

def resolve-application [out: string, selector: string] {
    let kind = if $selector == 'firmware' or ($selector | str starts-with 'bin:') {
        '--bin'
    } else {
        '--example'
    }
    let name = if $selector == 'firmware' {
        'firmware'
    } else if ($selector | str starts-with 'bin:') {
        $selector | str replace 'bin:' ''
    } else if ($selector | str starts-with 'example:') {
        $selector | str replace 'example:' ''
    } else if $selector == 'async' {
        'async_probe'
    } else if $selector == 'sdio' {
        'sdio_probe'
    } else if $selector == 'aic' {
        'aic8800_probe'
    } else if $selector == 'wifi' {
        'aic8800_boot'
    } else {
        $selector
    }
    let valid = ($name | str replace -r '^[A-Za-z0-9_-]+$' '') | is-empty
    if not $valid {
        fail $'invalid application name: ($name)'
    }
    let elf = if $kind == '--bin' {
        $out | path join $name
    } else {
        $out | path join 'examples' $name
    }
    {kind: $kind name: $name elf: $elf}
}

def split-application [values, fallback: string] {
    if ($values | is-empty) {
        {application: $fallback args: []}
    } else {
        let first = $values | get 0
        if ($first | str starts-with '-') {
            {application: $fallback args: $values}
        } else {
            {application: $first args: ($values | skip 1)}
        }
    }
}

def invoke-cargo [arguments] {
    ^cargo ...$arguments
}

def build-application [profile: string, out: string, application: string, extra] {
    let target = resolve-application $out $application
    let arguments = (['build' '--locked'] ++ (profile-args $profile) ++ [$target.kind $target.name] ++ $extra)
    invoke-cargo $arguments
}

def flash-application [profile: string, out: string, application: string, extra] {
    let target = resolve-application $out $application
    let arguments = (['run' '--locked'] ++ (profile-args $profile) ++ [$target.kind $target.name '--' '--no-monitor'] ++ $extra)
    invoke-cargo $arguments
}

def run-application [profile: string, out: string, application: string, extra] {
    let target = resolve-application $out $application
    let arguments = (['run' '--locked'] ++ (profile-args $profile) ++ [$target.kind $target.name '--'] ++ $extra)
    invoke-cargo $arguments
}

def p4flash-application [out: string, action: string, application: string, extra] {
    let target = resolve-application $out $application
    let arguments = (['p4flash' $action $target.elf] ++ $extra)
    invoke-cargo $arguments
}

def dispatch [profile: string, out: string, action: string, application: string, extra] {
    match $action {
        'build' => (build-application $profile $out $application $extra)
        'flash' => (flash-application $profile $out $application $extra)
        'run' => (run-application $profile $out $application $extra)
        'check' => (p4flash-application $out 'check' $application $extra)
        'probe' => (p4flash-application $out 'probe' $application $extra)
        'monitor' => (p4flash-application $out 'monitor' $application $extra)
        _ => (fail $'unknown application action: ($action)')
    }
}

def generic-application [profile: string, out: string, fallback: string, values] {
    let action = value-at $values 0 'run'
    let after_action = if ($values | is-empty) { [] } else { $values | skip 1 }
    let split = split-application $after_action $fallback
    dispatch $profile $out $action $split.application $split.args
}

def capture-options [values, default_ms: string] {
    if ($values | is-empty) {
        let options = if $default_ms == '' { [] } else { [$'--capture-ms=($default_ms)'] }
        return $options
    }
    let first = $values | get 0
    if ($first | str starts-with '-') {
        return $values
    }
    let after_ms = $values | skip 1
    let expect = if ($after_ms | is-empty) {
        ''
    } else {
        let candidate = $after_ms | get 0
        if ($candidate | str starts-with '-') { '' } else { $candidate }
    }
    let extra_start = if $expect == '' { 0 } else { 1 }
    let extra = $after_ms | skip $extra_start
    let capture = if $first == '' { [] } else { [$'--capture-ms=($first)'] }
    let expected = if $expect == '' { [] } else { [$'--expect=($expect)'] }
    $capture ++ $expected ++ $extra
}

def sdio-options [sdio: string] {
    match $sdio {
        '20' => []
        '40' => ['--sdio-high-speed']
        _ => (fail 'sdio must be 20 or 40')
    }
}

def provisioning-options [ssid: string, password: string, capture_ms: string] {
    if $ssid == '' {
        fail '请指定网络名称或设置 WIFI_SSID'
    }
    let password_option = if $password == '' { [] } else { [$'--wifi-password=($password)'] }
    $password_option ++ [$'--wifi-ssid=($ssid)' $'--capture-ms=($capture_ms)']
}

def scenario-probe [profile: string, out: string, application: string, options] {
    dispatch $profile $out 'probe' $application $options
}

def wifi-command [profile: string, out: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let capture_ms = value-at $values 2 '30000'
    let application = value-at $values 3 $default_application
    let options = (provisioning-options $ssid $password $capture_ms) ++ (sdio-options '20')
    scenario-probe $profile $out $application $options
}

def download-command [profile: string, out: string, sdio: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let url = value-at $values 2 $DEFAULT_DOWNLOAD
    let capture_ms = value-at $values 3 '180000'
    let application = value-at $values 4 $default_application
    let options = (provisioning-options $ssid $password $capture_ms) ++ ['--download=' + $url] ++ (sdio-options $sdio)
    scenario-probe $profile $out $application $options
}

def net-command [profile: string, out: string, sdio: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let http = value-at $values 2 $DEFAULT_HTTP
    let ntp = value-at $values 3 $DEFAULT_NTP
    let capture_ms = value-at $values 4 '90000'
    let application = value-at $values 5 $default_application
    let options = (provisioning-options $ssid $password $capture_ms) ++ [
        '--self-check'
        $'--http-host=($http)'
        $'--ntp-host=($ntp)'
    ] ++ (sdio-options $sdio)
    scenario-probe $profile $out $application $options
}

def lan-command [profile: string, out: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let rounds = value-at $values 2 '5'
    let capture_ms = value-at $values 3 '45000'
    let application = value-at $values 4 $default_application
    let options = (provisioning-options $ssid $password $capture_ms) ++ [$'--net-check=($rounds)']
    scenario-probe $profile $out $application $options
}

def bench-command [profile: string, out: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let rounds = value-at $values 2 '10'
    let capture_ms = value-at $values 3 '45000'
    let application = value-at $values 4 $default_application
    let options = (provisioning-options $ssid $password $capture_ms) ++ [$'--bench=($rounds)']
    scenario-probe $profile $out $application $options
}

def stress-command [profile: string, out: string, sdio: string, default_ssid: string, default_application: string, values] {
    let ssid = value-at $values 0 $default_ssid
    let password = value-at $values 1 ''
    let rounds = value-at $values 2 '3'
    let http = value-at $values 3 $DEFAULT_HTTP
    let ntp = value-at $values 4 $DEFAULT_NTP
    let requested_ms = value-at $values 5 ''
    let application = value-at $values 6 $default_application
    let capture_ms = if $requested_ms == '' {
        (60000 + 60000 * ($rounds | into int)) | into string
    } else {
        $requested_ms
    }
    let options = (provisioning-options $ssid $password $capture_ms) ++ [
        '--self-check'
        $'--stress=($rounds)'
        $'--http-host=($http)'
        $'--ntp-host=($ntp)'
    ] ++ (sdio-options $sdio)
    scenario-probe $profile $out $application $options
}

def reset-sdio-command [profile: string, out: string, default_application: string, values] {
    let capture_ms = value-at $values 0 '15000'
    let application = value-at $values 1 $default_application
    scenario-probe $profile $out $application ['--reset-sdio' $'--capture-ms=($capture_ms)']
}

def sdio-timing-command [profile: string, out: string, default_application: string, values] {
    let mhz = value-at $values 0 '40'
    let phase = value-at $values 1 ''
    let divider = value-at $values 2 '4'
    let capture_ms = value-at $values 3 '30000'
    let application = value-at $values 4 $default_application
    let phase_option = if $phase == '' { [] } else { [$'--sdio-phase=($phase)'] }
    let options = [$'--sdio-timing=($mhz)'] ++ $phase_option ++ [$'--sdio-divider=($divider)' $'--capture-ms=($capture_ms)']
    scenario-probe $profile $out $application $options
}

def examples-command [profile: string] {
    let arguments = (['build' '--locked'] ++ (profile-args $profile) ++ ['--examples'])
    invoke-cargo $arguments
}

def release-command [] {
    invoke-cargo ['build' '--release' '--locked' '--bin' 'firmware' '--examples']
    invoke-cargo ['build' '--release' '--locked' '-p' 'p4flash' '--target' 'host-tuple']
}

def test-command [values] {
    let package = value-at $values 0 'all'
    let extra = if ($values | is-empty) or $package == 'all' { $values } else { $values | skip 1 }
    let arguments = if $package == 'all' {
        ['test' '--locked' '-p' 'network' '-p' 'wireless' '-p' 'p4flash' '--target' 'host-tuple'] ++ $extra
    } else {
        ['test' '--locked' '-p' $package '--target' 'host-tuple'] ++ $extra
    }
    invoke-cargo $arguments
}

def lint-command [] {
    invoke-cargo ['clippy' '--locked' '--workspace' '--exclude' 'p4flash' '--bins' '--lib' '--examples' '--' '-D' 'warnings']
    invoke-cargo ['clippy' '--locked' '-p' 'network' '-p' 'wireless' '-p' 'p4flash' '--target' 'host-tuple' '--all-targets' '--' '-D' 'warnings']
}

def check-command [profile: string] {
    ^just --fmt --check
    invoke-cargo ['fmt' '--all' '--' '--check']
    invoke-cargo ['build' '--locked' '--workspace' '--exclude' 'p4flash']
    examples-command $profile
    release-command
    test-command []
    lint-command
}

def main [profile: string, sdio: string, target_application: string, wireless_application: string, command: string, ...values: string] {
    let out = target-dir $profile
    let default_ssid = ($env.WIFI_SSID? | default '')
    match $command {
        'app' => (generic-application $profile $out $target_application $values)
        'build' => {
            let split = split-application $values $target_application
            dispatch $profile $out 'build' $split.application $split.args
        }
        'flash' => {
            let split = split-application $values $target_application
            dispatch $profile $out 'flash' $split.application $split.args
        }
        'run' => {
            let split = split-application $values $target_application
            let options = capture-options $split.args ''
            dispatch $profile $out 'run' $split.application $options
        }
        'monitor' => {
            let split = split-application $values $target_application
            let options = capture-options $split.args '15000'
            dispatch $profile $out 'monitor' $split.application $options
        }
        'probe' => {
            let split = split-application $values $target_application
            let options = capture-options $split.args ''
            dispatch $profile $out 'probe' $split.application $options
        }
        'elf' => {
            let split = split-application $values $target_application
            build-application $profile $out $split.application []
            dispatch $profile $out 'check' $split.application []
        }
        'wifi' => (wifi-command $profile $out $default_ssid $wireless_application $values)
        'download' => (download-command $profile $out $sdio $default_ssid $wireless_application $values)
        'net' => (net-command $profile $out $sdio $default_ssid $wireless_application $values)
        'lan' => (lan-command $profile $out $default_ssid $wireless_application $values)
        'bench' => (bench-command $profile $out $default_ssid $wireless_application $values)
        'stress' => (stress-command $profile $out $sdio $default_ssid $wireless_application $values)
        'reset-sdio' => (reset-sdio-command $profile $out $wireless_application $values)
        'sdio-timing' => (sdio-timing-command $profile $out $wireless_application $values)
        'examples' => (examples-command $profile)
        'release' => (release-command)
        'test' => (test-command $values)
        'lint' => (lint-command)
        'check' => (check-command $profile)
        'fmt' => {
            ^just --fmt
            invoke-cargo ['fmt' '--all']
        }
        'board-info' => (^nix 'shell' 'nixpkgs#espflash' '-c' 'espflash' 'board-info')
        _ => (fail $'unknown project command: ($command)')
    }
}
