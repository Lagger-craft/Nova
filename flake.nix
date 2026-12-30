# Nix flake for Nova. The package builds the `nova` desktop app (GPUI);
# `nova-server` ships in the same workspace. Runtime libraries are wrapped
# onto the binaries because GPUI links Wayland/X11/Vulkan/ALSA at load time.
{
  description = "Nova: desktop front-end for Gentle Shell (GPUI + gpui-kit)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      rust-overlay,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };

        # Rust libraries GPUI loads at runtime on Linux.
        runtimeLibs = with pkgs; [
          vulkan-loader
          wayland
          libxkbcommon
          libx11
          libxcursor
          libxrandr
          libxi
          libxinerama
          alsa-lib
          fontconfig
          freetype
          expat
          libpulseaudio
          libGL
          onnxruntime
          # Voice: Kokoro dlopens libespeak-ng.so.1 at runtime
          # (crates/app/src/features/voice/espeak.rs); without it on the
          # wrapper's LD_LIBRARY_PATH every local reply fails phonemization.
          espeak-ng
        ];

        # Keep in lockstep with Cargo.toml (edition 2024 needs >= 1.85).
        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          targets = [ ];
        };

        # cleanSource drops .git/, result/, editor noise; the workspace,
        # vendored patch source and packaging assets all survive.
        src = pkgs.lib.cleanSource ./.;
      in
      {
        packages = {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "nova";
            version = builtins.head (builtins.match ".*version = \"([^\"]+)\".*" (builtins.readFile ./Cargo.toml));
            inherit src;

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
              copyDesktopItems
            ];

            buildInputs = with pkgs; [
              fontconfig
              freetype
              alsa-lib
              libxkbcommon
              libGL
              vulkan-loader
              glib
              gtk3
              openssl
              pkgs.gst_all_1.gstreamer
              pkgs.gst_all_1.gst-plugins-base
              webkitgtk_4_1
              onnxruntime
            ];

            # openssl-sys uses pkg-config to find the system OpenSSL.
            OPENSSL_NO_VENDOR = "1";
            # ort-sys: never fetch prebuilt onnxruntime binaries from the CDN
            # (no network in the Nix sandbox); link the system one instead,
            # same pattern as nixpkgs' hyprwhspr-rs.
            ORT_STRATEGY = "system";
            ORT_LIB_LOCATION = "${pkgs.lib.getLib pkgs.onnxruntime}/lib";
            ORT_PREFER_DYNAMIC_LINK = "1";

            doCheck = false;

            desktopItems = [
              (pkgs.makeDesktopItem {
                name = "nova";
                desktopName = "Nova";
                genericName = "AI Coding Shell";
                comment = "Desktop front-end for Gentle Shell";
                exec = "nova %f";
                icon = "nova";
                terminal = false;
                categories = [ "Development" "IDE" ];
                startupWMClass = "dev.nova.gpui";
              })
            ];

            postInstall = ''
              install -Dm644 packaging/icons/icon-512.png \
                $out/share/icons/hicolor/512x512/apps/nova.png
              install -Dm644 packaging/icons/icon.svg \
                $out/share/icons/hicolor/scalable/apps/nova.svg
            '';

            postFixup = ''
              for bin in $out/bin/*; do
                wrapProgram "$bin" \
                  --prefix LD_LIBRARY_PATH ':' "${pkgs.lib.makeLibraryPath runtimeLibs}"
              done
            '';

            meta = with pkgs.lib; {
              description = "Desktop front-end for Gentle Shell";
              homepage = "https://github.com/Lagger-craft/Nova";
              license = licenses.mit;
              platforms = platforms.linux ++ platforms.darwin;
              mainProgram = "nova";
            };
          };

          nova-server = pkgs.rustPlatform.buildRustPackage {
            pname = "nova-server";
            version = "0.1.35";
            inherit src;

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = with pkgs; [ pkg-config makeWrapper ];
            buildInputs = with pkgs; [ fontconfig freetype ];

            doCheck = false;

            postFixup = ''
              for bin in $out/bin/*; do
                wrapProgram "$bin" \
                  --prefix LD_LIBRARY_PATH ':' "${pkgs.lib.makeLibraryPath runtimeLibs}"
              done
            '';

            meta.mainProgram = "nova-server";
          };
        };

        devShells.default = pkgs.mkShell {
          packages = [
            rustToolchain
            # Locale checks: node scripts/check-locales.mjs
            pkgs.nodejs
            pkgs.pkg-config
            # dev -dev libraries the desktop build links through pkg-config
            # (glib-sys, gobject-sys, gtk3-sys, webkit2gtk-sys…).
            pkgs.glib
            pkgs.gtk3
            pkgs.webkitgtk_4_1
            pkgs.openssl
            pkgs.gst_all_1.gstreamer
            pkgs.gst_all_1.gst-plugins-base
          ]
          ++ runtimeLibs;

          shellHook = ''
            export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}:''${LD_LIBRARY_PATH:-}"
            echo "Nova dev shell: cargo run -p nova -- [FOLDER]"
          '';
        };

        # The default package is what a system flake in /etc/nixos consumes:
        #   inputs.nova.url = "github:Lagger-craft/Nova";
        #   environment.systemPackages = [ inputs.nova.packages.${pkgs.system}.default ];
      }
    );
}
