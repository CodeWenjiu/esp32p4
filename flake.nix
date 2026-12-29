{
  description = "ESP32-P4 bare-metal Rust and PCB development";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { nixpkgs, rust-overlay, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      rust = pkgs.rust-bin.stable.latest.minimal.override {
        targets = [ "riscv32imafc-unknown-none-elf" ];
        extensions = [ "rustfmt" "clippy" "rust-analyzer" ];
      };

      # Use the compiler directly so the launcher cannot switch toolchains at runtime.
      pcb = pkgs.stdenvNoCC.mkDerivation rec {
        pname = "diode-pcb";
        version = "0.4.122";
        src = pkgs.fetchurl {
          url = "https://github.com/diodeinc/pcb/releases/download/v${version}/pcbc-x86_64-unknown-linux-gnu";
          hash = "sha256-vjwDay6yn5RBK9Q3RbE/Djmylb9vxgPe+h4U4D3xt38=";
        };
        stdlib = pkgs.fetchurl {
          url = "https://github.com/diodeinc/pcb/releases/download/v${version}/stdlib.tar.zst";
          hash = "sha256-ipePB5+CIuvTSRVTTGuSqhGoLonQeChwERO3rJ7u3Mk=";
        };
        dontUnpack = true;
        nativeBuildInputs = [ pkgs.autoPatchelfHook pkgs.zstd ];
        installPhase = ''
          install -Dm755 "$src" "$out/bin/pcbc"
          ln -s pcbc "$out/bin/pcb"
          mkdir -p "$out/lib/std"
          tar --zstd -xf "$stdlib" -C "$out/lib/std"
        '';
      };

      kicadPython = pkgs.python3.withPackages (ps: [ ps.kicad ps.wxpython_4_3 ]);
      jlcTypes = pkgs.fetchurl {
        url = "https://registry.npmjs.org/@jlceda/pro-api-types/-/pro-api-types-0.4.34.tgz";
        hash = "sha256-3/axSORdGYODkM4zLRrG7S5ghTlR3DrOnq90C1sbVfk=";
      };

      pythonFontTools = pkgs.python3.withPackages (ps: [ ps.fonttools ]);

      # Source Han Sans 2.005 ships as a collection; Slint's fontique loader
      # expects one face here, so extract the static Simplified Chinese Regular.
      # The extracted face is renamed because Source is an OFL Reserved Font Name.
      cjkFont = pkgs.runCommand "source-han-sans-sc-regular-${pkgs.source-han-sans.version}" {
        nativeBuildInputs = [ pythonFontTools ];
      } ''
        mkdir -p "$out/share/fonts/opentype"
        python3 - <<'PY'
        import os
        from fontTools.ttLib import TTCollection

        ttc = TTCollection("${pkgs.source-han-sans}/share/fonts/truetype/SourceHanSans.ttc")
        matches = [
            face for face in ttc.fonts
            if face["name"].getDebugName(6) == "SourceHanSansSC-Regular"
        ]
        if len(matches) != 1:
            raise SystemExit(f"expected one SourceHanSansSC-Regular face, found {len(matches)}")

        face = matches[0]
        names = {
            1: "ESPP4 Han Sans SC",
            3: "2.005;ADBO;ESPP4HanSansSC-Regular;ADOBE",
            4: "ESPP4 Han Sans SC Regular",
            6: "ESPP4HanSansSC-Regular",
        }
        for record in face["name"].names:
            if record.nameID in names:
                record.string = names[record.nameID].encode(record.getEncoding())
        face.save(
            os.path.join(os.environ["out"], "share/fonts/opentype/ESPP4HanSansSC-Regular.otf")
        )
        PY
      '';

      # BearSSL is built for the host and the bare RISC-V target from the
      # same locked source. Only its portable, caller-buffered engine is linked.
      bearSrc = pkgs.fetchurl {
        name = "bearssl-7bea48e.tar.gz";
        url = "https://www.bearssl.org/gitweb/?p=BearSSL;a=snapshot;h=7bea48e5e850ab4cafbe68d3765cdaba13a86d6f;sf=tgz";
        hash = "sha256-7Tl4MrFhNYJzfZwc4Bwa90rWqenFKjQeJEM5h82g83I=";
      };
      tls = pkgs.runCommandCC "p4-bearssl-7bea48e" {} ''
        tar xf ${bearSrc} --strip-components=1
        mkdir -p "$out"/{inc,host,rv32} rv
        cp inc/*.h "$out/inc/"
        make -j"$NIX_BUILD_CORES" build/brssl build/libbearssl.a
        cp build/libbearssl.a "$out/host/"
        build/brssl ta ${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt > "$out/inc/roots.h"
        cat > "$out/rv32/string.h" <<'HEADER'
        #include <stddef.h>
        void *memcpy(void *, const void *, size_t);
        void *memmove(void *, const void *, size_t);
        void *memset(void *, int, size_t);
        int memcmp(const void *, const void *, size_t);
        size_t strlen(const char *);
        HEADER
        export CC=${pkgs.llvmPackages.clang-unwrapped}/bin/clang
        export TLS_OUT="$out"
        find src -name '*.c' -print0 | xargs -0 -P "$NIX_BUILD_CORES" -n 1 sh -ec '
          "$CC" --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f \
            -Os -ffreestanding -fno-strict-aliasing -ffunction-sections -fdata-sections \
            -Iinc -Isrc -I"$TLS_OUT/rv32" -c "$1" -o "rv/$(basename "$1").o"
        ' sh
        ${pkgs.llvmPackages.llvm}/bin/llvm-ar crs "$out/rv32/libbearssl.a" rv/*.o
      '';

      # Only fetch the D80N U02C set, not the entire linux-firmware tree.
      aicFirmware = let
        rev = "9aaaf33adb15bf379f002eaf748fefc5cb67ef61";
        fetch = path: sha256: pkgs.fetchurl {
          url = "https://gitlab.com/kernel-firmware/linux-firmware/-/raw/${rev}/${path}";
          inherit sha256;
        };
        image = part: fetch "aic/aic8800d80n/fmacfw_${part}_8800d80n_u02c.bin";
      in pkgs.linkFarmFromDrvs "aic8800d80n-u02c-g06c0dce" [
        (image "cinit"     "a932f447f647b7bcaa3bdf7e664cbd1e987127d4d5c3eb318627d97f1a057a47")
        (image "patch"     "9affc060e9467ae82777915eb7e5fa5d8a654cd94da3c470d9346eaae02632f3")
        (image "patch_tbl" "4428675c15cbc9f21403228c6194025debe8acb8f274ac68fa22798e977df21e")
        (image "calib"     "9607ce317b4b3242d4cfe9e5b591748a30a9c70823522ce84495f9b334640172")
        (fetch "LICENSES/LICENSE.aic" "32abfdc0476b2ddb9942d01b0fbe798a581d4618c88931d50d8e0e8ab142f513")
      ];
    in {
      packages.${system}.aic8800-firmware = aicFirmware;
      devShells.${system} = {
        default = pkgs.mkShell {
          packages = [ rust pkgs.just pkgs.openssl pkgs.python3 ];
          P4_BEARSSL = tls;
          P4_CLANG = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
          P4_LLVM_AR = "${pkgs.llvmPackages.llvm}/bin/llvm-ar";
          AIC8800_FIRMWARE_DIR = aicFirmware;
          SLINT_DEFAULT_FONT = "${pkgs.dejavu_fonts}/share/fonts/truetype/DejaVuSans.ttf";
          SLINT_FONT_PATH = "${cjkFont}/share/fonts/opentype/ESPP4HanSansSC-Regular.otf";
        };

        pcb = pkgs.mkShell {
          packages = [
            pcb pkgs.kicad-small kicadPython pkgs.git pkgs.uv
            rust pkgs.esbuild pkgs.typescript pkgs.nodejs
          ];
          JLC_API_TYPES = pkgs.runCommand "jlceda-pro-api-0.4.34.d.ts" { } ''
            tar -xOzf ${jlcTypes} package/index.d.ts > "$out"
          '';
          UV_PYTHON = "${pkgs.python3}/bin/python3";
          KICAD_PYTHON_INTERPRETER = pkgs.lib.getExe kicadPython;
        };
      };
    };
}
