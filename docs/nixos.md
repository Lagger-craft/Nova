# NixOS

How to build and install Nova on NixOS with the repository's `flake.nix`.
The system flake (in `/etc/nixos`) and this project's flake have separate
roles: the repository's flake declares how Nova builds; the system flake only
consumes it, so nothing is duplicated.

## What the flake provides

| Output | What it is |
| --- | --- |
| `packages.<system>.default` | The `nova` desktop app, wrapped with its runtime libraries and the `.desktop` entry + icons from `packaging/` |
| `packages.<system>.nova-server` | The headless server (`crates/server`) |
| `devShells.<system>.default` | Rust toolchain, Node.js (for `scripts/check-locales.mjs`), `pkg-config` and every runtime library on `LD_LIBRARY_PATH` |

## Commands

```bash
nix run /path/to/Nova                  # try the app without installing
nix profile install /path/to/Nova      # install into your user profile
nix build /path/to/Nova                # build and link ./result/bin/nova
nix develop /path/to/Nova              # dev shell: cargo run -p nova -- …
nix build .#nova-server                # only the headless server
```

## Consuming it from the system flake

```nix
# /etc/nixos/flake.nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nova.url = "path:/home/<you>/Projects/Nova";  # or git+https once published
  };

  outputs = { self, nixpkgs, nova, ... }: {
    nixosConfigurations.<hostname> = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [ ./configuration.nix ];
      specialArgs = { inherit nova; };
    };
  };
}
```

```nix
# /etc/nixos/configuration.nix
{ nova, ... }: {
  environment.systemPackages = [ nova.packages.x86_64-linux.default ];
}
```

Then `sudo nixos-rebuild switch --flake /etc/nixos` installs and updates Nova
with every rebuild. While the project is in development, prefer
`nix profile install` so experiments do not force a full system rebuild.

## Runtime notes

- Nova launches `gentle-shell --mode rpc`; that binary must be on the user's
  `PATH` (installed with `npm install -g gentle-pi --allow-scripts=gentle-pi`
  and set up once with `gentle-shell setup`).
- The flake wraps both binaries with `LD_LIBRARY_PATH` covering Wayland, X11,
  Vulkan, ALSA/Pulse, OpenGL, fontconfig and ONNX Runtime, so the app opens
  without the usual "compiles but will not start" NixOS problem.
- Voice (`pw-record`, `pactl`, `mpv`, `yt-dlp`, …) and the rest of the runtime
  tools come from the user's environment, not from the flake; install them in
  your system or home-manager config if you want the voice pipeline. See
  [Runtime requirements](../README.md#runtime-requirements).

## Why the derivation looks the way it does

| Problem | Fix in `flake.nix` |
| --- | --- |
| GPUI on Linux links GTK/glib stack | `glib`, `gtk3` in `buildInputs` |
| `openssl-sys` cannot find OpenSSL | `openssl` + `OPENSSL_NO_VENDOR = "1"` |
| GStreamer pkg-config files | `pkgs.gst_all_1.gstreamer` and `pkgs.gst_all_1.gst-plugins-base` (there is no bare `gstreamer` attr) |
| `libsoup-3.0` needed by the GTK/web stack | `webkitgtk_4_1` |
| `ort-sys` downloads prebuilt ONNX Runtime from a CDN, which the Nix sandbox cannot do | nixpkgs pattern: `ORT_STRATEGY = "system"`, `ORT_LIB_LOCATION = "${lib.getLib onnxruntime}/lib"`, `ORT_PREFER_DYNAMIC_LINK = "1"` |
| Naive `cleanSourceWith` filters get absolute paths | plain `lib.cleanSource ./.` |
| Nix only sees git-tracked files | the flake must be `git add`ed before the first build |
