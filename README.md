# deskshell

A desktop shell for Hyprland, written in Rust with [iced](https://github.com/iced-rs/iced).

It is one person's daily desktop, built for Arch Linux, Hyprland and a YubiKey. It works, but expect rough edges and opinions baked in.

## What is in it

| Binary | Does |
|---|---|
| `deskshell` | The bar, the panels (launcher, hub, calendar, clipboard history, media, notifications, overview, keybindings, updates, screen share picker), toasts, the polkit agent and the keyring prompt. It also starts the session (`deskshell session`). |
| `deskshell-lock` | The session lock. It runs on its own, so a shell crash never unlocks or blocks it. |
| `deskshell-pam` | A small PAM worker, one per unlock attempt, so a pending touch can always be cancelled. |
| `deskshell-greeter` | A greetd greeter. |
| `deskshell-gpg` | A proxy on gpg-agent's socket that tells the shell when GPG waits for a key touch. |
| `deskshell-bridge` | One-way bridges to a second user who runs apps (such as games) in the same Wayland session: a filtered Wayland socket, app launches, desktop shortcuts, notifications and tray. |

Services talk to the system over protocols (D-Bus, Wayland, the PulseAudio protocol, Hyprland IPC) instead of linking C libraries. The release binaries link only glibc, the unwinder and, for `deskshell-pam`, libpam.

## Build

The toolchain is pinned in `rust-toolchain.toml`.

```sh
cargo build --release
```

On Arch, `packaging/PKGBUILD` builds the checked out commit:

```sh
cd packaging && makepkg -si
systemctl --user enable --now deskshell.service
```

The greetd files land in `/usr/share/deskshell/greetd` and stay inactive until you copy them into `/etc`.

Each `v*` tag builds the same package in an Arch container and attaches it to a GitHub release with a `SHA256SUMS` file. The release package is built for Zen 5 (`TARGET_CPU=znver5`) and does not run on older CPUs. `packaging/ci-build.sh` is that build and runs in a local `archlinux:base-devel` container too. Leave `TARGET_CPU` unset for a generic x86-64 build.

## Configure

Copy `crates/ui/theme.example.toml` to `~/.config/deskshell/theme.toml` and keep only the keys you change. The shell reloads it on save.

The Hub's Terminal and nmtui buttons and the update log open kitty windows of class `deskshell-floating`. They float only with a Hyprland window rule, for example:

```lua
hl.window_rule({
    name   = "deskshell-floating",
    match  = { class = "^deskshell-floating$" },
    float  = true,
    center = true,
    size   = "1100 720",
})
```

## Test

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests that need a compositor, PAM or greetd run in disposable KVM guests. See [`dev/vm/README.md`](dev/vm/README.md).

## License

MIT or Apache-2.0, at your option. The bundled fonts keep their own licenses (`crates/ui/assets/fonts`). `vendor/iced_wgpu` is a patched copy of iced_wgpu under MIT (see `vendor/README.md`).
