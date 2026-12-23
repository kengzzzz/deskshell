#!/usr/bin/env bash
# Records the README demo GIF in a disposable dev/vm guest. Run from anywhere: dev/vm/demo/record.sh [OUT.gif]
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$here/../../.." && pwd)
vm=$root/dev/vm/vm
out=${1:-$root/assets/readme-demo.gif}
profile=${DEMO_PROFILE:-debug}
width=${DEMO_WIDTH:-1280}
fps=${DEMO_FPS:-20}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/deskshell-demo/pkg
packages=(papirus-icon-theme libqalculate htop less)
# More vCPUs than the default 2 let llvmpipe keep the shell's animations near 30 fps.
export DESKSHELL_VM_CPUS=${DESKSHELL_VM_CPUS:-6}

for tool in cargo magick ffmpeg python3; do
    command -v "$tool" > /dev/null || { echo "record: $tool not found" >&2; exit 1; }
done

work=$(mktemp -d "${TMPDIR:-/tmp}/deskshell-demo.XXXXXX")
slot=''
capture=''
cleanup() {
    [[ -n $capture ]] && kill "$capture" 2> /dev/null || true
    [[ -n $slot ]] && "$vm" down "$slot" || true
    if [[ -n ${DEMO_KEEP:-} ]]; then
        echo "record: kept $work" >&2
    else
        rm -rf "$work"
    fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

started=$SECONDS
note() { printf 'record: %3d s  %s\n' $((SECONDS - started)) "$*" >&2; }

note "building ($profile)"
flags=()
[[ $profile == release ]] && flags+=(--release)
(cd "$root" && cargo build -q "${flags[@]}" -p deskshell -p deskshell-lock -p deskshell-pam -p deskshell-wallpaper \
    && cargo build -q "${flags[@]}" -p deskshell --example media_guest_player)
bin=/work/$profile

magick -size 2100x900 -define gradient:angle=120 gradient:'#0a0f2a-#251a55' \
    \( -size 160x90 xc:none \
       -fill '#3d6bff' -draw 'circle 33,22 33,57' \
       -fill '#8a4dff' -draw 'circle 132,75 132,112' \
       -fill '#1fb5c9' -draw 'circle 110,5 110,27' \
       -blur 0x17 -filter Gaussian -resize 2100x900! -channel A -evaluate multiply 0.5 +channel \) \
    -compose screen -composite -depth 8 -type TrueColor "$work/wallpaper.png"

note "booting a guest with $DESKSHELL_VM_CPUS vCPUs"
slot=$("$vm" up --share "$root/target")

# Package files are cached on the host, so later runs skip the slow downloads.
mkdir -p "$cache"
if compgen -G "$cache/*.pkg.tar.zst" > /dev/null; then
    tar -C "$cache" -cf - . | "$vm" ssh "$slot" tar -C /var/cache/pacman/pkg -xf -
fi
note "installing ${packages[*]}"
"$vm" ssh "$slot" pacman -Sy --noconfirm --needed "${packages[@]}" > "$work/pacman.log" 2>&1 \
    || { cat "$work/pacman.log" >&2; exit 1; }
"$vm" ssh "$slot" tar -C /var/cache/pacman/pkg -cf - . | tar -C "$cache" -xf -

note "setting up the session"
"$vm" ssh "$slot" mkdir -p /tmp/demo
for file in "$work/wallpaper.png" "$here/hyprland.lua" "$here/guest-setup.sh"; do
    "$vm" push "$slot" "$file" /tmp/demo/
done
"$vm" ssh "$slot" sh /tmp/demo/guest-setup.sh "$bin" > /dev/null
"$vm" hid "$slot" plug
# The fake key never reports a touch wait on its hidraw node, so the lock gets the touch view
# only when it cannot open the node.
"$vm" ssh "$slot" 'setfacl -b /dev/hidraw*'

marks=$work/marks
mark() { printf '%s %s\n' "$(date +%s%N)" "$1" >> "$marks"; }
hold() { mark hold; sleep "$1"; mark go; }
guest() { "$vm" ssh "$slot" "$@" > /dev/null; }
ipc() { guest as-tester "$bin/deskshell" ipc "$@"; }
key() { "$vm" key "$slot" "$@"; }
typing() {
    local text=$1 i
    for ((i = 0; i < ${#text}; i++)); do
        "$vm" type "$slot" "${text:i:1}"
    done
}

note "recording"
python3 -I "$here/vnc-capture.py" $((5900 + slot)) "$work/capture.vcap" &
capture=$!
# htop (3 s refresh) settles after the setup's load before the first frame.
sleep 4
mark start
hold 1.2

ipc launcher toggle
hold 0.3
typing term
hold 1.1
key ctrl-a backspace
typing '12*7+3'
hold 1.2
key esc

guest as-tester busctl --user call org.freedesktop.Notifications /org/freedesktop/Notifications \
    org.freedesktop.Notifications Notify "'susssasa{sv}i'" Terminal 0 utilities-terminal \
    "'Build finished'" "'deskshell compiled in 42 s'" 0 0 4000
hold 1.3

ipc hub show
hold 1.2
ipc isolation on
hold 1.5
ipc hub hide
hold 1.2
ipc notifications clear

guest as-tester systemd-run --user --quiet --unit=demo-player "$bin/examples/media_guest_player" --name Music \
    --title "'Ambient Study No.'" --artist "'Sample Artist'" --art file
hold 0.7
ipc media show
hold 1.4
ipc media hide

ipc calendar show
hold 1.4
ipc calendar hide

ipc overview show
hold 1.4
key esc

ipc lock lock
hold 0.4
# The lock covers the desktop, so it can go back to how the loop starts.
guest as-tester systemctl --user stop demo-player
ipc notifications clear
typing 123456
hold 0.3
key ret
# The touch wait (touch_delay_ms in guest-setup.sh), the check and the fade out, then the desktop.
hold 3
mark end
[[ $("$vm" ssh "$slot" as-tester "$bin/deskshell" ipc lock isLocked) == false ]] \
    || { echo "record: the session is still locked at the end" >&2; exit 1; }
kill "$capture"
wait "$capture" || true
capture=''

"$vm" down "$slot"
slot=''

note "assembling"
python3 -I "$here/frames.py" "$work/capture.vcap" "$marks" "$fps" \
    | ffmpeg -loglevel error -f rawvideo -pixel_format bgr0 -video_size 2100x900 -framerate "$fps" -i - \
        -c:v ffv1 "$work/demo.mkv"
filters="scale=$width:-2:flags=lanczos"
ffmpeg -loglevel error -i "$work/demo.mkv" -vf "$filters,palettegen=stats_mode=diff" -y "$work/palette.png"
mkdir -p "$(dirname -- "$out")"
ffmpeg -loglevel error -i "$work/demo.mkv" -i "$work/palette.png" \
    -lavfi "${filters}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
    -loop 0 -y "$out"
note "wrote $out ($(du -h "$out" | cut -f1))"
