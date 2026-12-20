{
  description = "ESPP4-A bare-metal Rust development";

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
      devShells.${system}.default = pkgs.mkShell {
        packages = [ rust pkgs.just ];
        AIC8800_FIRMWARE_DIR = aicFirmware;
        SLINT_DEFAULT_FONT = "${pkgs.dejavu_fonts}/share/fonts/truetype/DejaVuSans.ttf";
        SLINT_FONT_PATH = "${cjkFont}/share/fonts/opentype/ESPP4HanSansSC-Regular.otf";
      };
    };
}
