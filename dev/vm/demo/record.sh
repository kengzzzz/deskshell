#!/usr/bin/env bash
# Records the README demo GIF in a disposable dev/vm guest. Run from anywhere: dev/vm/demo/record.sh [OUT.gif]
# DEMO_SCENES="overview lock" records only some scenes, for a short take.
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$here/../../.." && pwd)
vm=$root/dev/vm/vm
out=${1:-$root/assets/readme-demo.gif}
profile=${DEMO_PROFILE:-debug}
wallpaper=${DEMO_WALLPAPER:-$here/wallpaper.jpg}
read -ra scenes <<< "${DEMO_SCENES:-launcher media calendar hub updates overview lock}"
screen_w=1760
screen_h=800
width=${DEMO_WIDTH:-1232}
# The guest draws about 30 frames per second. A GIF has steps of 10 ms, so 30 ms is the closest.
fps=${DEMO_FPS:-33.333}
lossy=${DEMO_LOSSY:-50}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/deskshell-demo/pkg
# The media panel's buttons are glyphs of the Nerd Font.
packages=(papirus-icon-theme libqalculate adwaita-cursors ttf-jetbrains-mono-nerd networkmanager hostapd gifsicle sudo python)
# More vCPUs than the default 2 let llvmpipe keep the shell's animations near 30 fps.
export DESKSHELL_VM_CPUS=${DESKSHELL_VM_CPUS:-6}

for tool in cargo magick ffmpeg python3; do
    command -v "$tool" > /dev/null || { echo "record: $tool not found" >&2; exit 1; }
done

[[ -r $wallpaper ]] || { echo "record: cannot read $wallpaper" >&2; exit 1; }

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

magick "$wallpaper" -auto-orient -resize "${screen_w}x$screen_h^" -gravity center -extent "${screen_w}x$screen_h" \
    -strip -depth 8 -type TrueColor "$work/wallpaper.png"
# The picture in the photo window, and the covers of the two tracks.
magick "$work/wallpaper.png" -gravity southeast -crop 900x600+100+0 +repage -resize 450x300 -colors 200 \
    "sixel:$work/photo.six"
magick -size 480x480 gradient:'#1b2a6b-#e58a6a' -fill '#ffe2b0' -draw 'circle 240,250 240,330' \
    -fill '#101a44' -draw 'path "M0,330 L120,260 L210,320 L330,230 L480,330 L480,480 L0,480 Z"' "$work/cover1.png"
magick -size 480x480 gradient:'#052a3a-#2bb39a' -fill '#eafff6' -draw 'circle 330,140 330,195' \
    -fill none -stroke '#d8fff2' -strokewidth 9 \
    -draw 'path "M-20,300 Q100,250 220,300 T460,300 T700,300"' \
    -draw 'path "M-20,350 Q100,300 220,350 T460,350 T700,350"' \
    -draw 'path "M-20,400 Q100,350 220,400 T460,400 T700,400"' "$work/cover2.png"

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
for file in "$work"/{wallpaper.png,photo.six,cover1.png,cover2.png} "$here/hyprland.lua" "$here/guest-setup.sh" \
    "$root/packaging/update-askpass"; do
    "$vm" push "$slot" "$file" /tmp/demo/
done
"$vm" ssh "$slot" sh /tmp/demo/guest-setup.sh "$bin" > /dev/null
"$vm" hid "$slot" plug

marks=$work/marks
qmp=${DESKSHELL_VM_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/deskshell-vm}/slots/$slot/qmp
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

# Marked as held, so that the pauses of the hand are not trimmed.
pointer() {
    mark hold
    python3 -I "$here/pointer.py" "$qmp" $screen_w $screen_h "$@"
    mark go
}

rest=1040,500

scene_launcher() {
    ipc launcher toggle
    hold 0.2
    typing pho
    hold 0.35
    key ctrl-a backspace
    typing '12*7+3'
    hold 0.5
    key esc
    hold 0.1
}

scene_media() {
    pointer at:$rest to:1390,32:500 wait:50 click
    hold 0.35
    pointer at:1390,32 to:1262,296:350 wait:60 click
    hold 0.55
    pointer at:1262,296 key:esc to:1665,32:380
}

scene_calendar() {
    pointer at:1665,32 wait:50 click
    hold 0.4
    pointer at:1665,32 to:1320,90:350 wait:50 click
    hold 0.35
    pointer at:1320,90 click
    hold 0.35
    pointer at:1320,90 key:esc to:$rest:350
}

# Two notifications go, and the update brings one. So the bar counts as many as at the start.
scene_hub() {
    guest as-tester busctl --user call org.freedesktop.Notifications /org/freedesktop/Notifications \
        org.freedesktop.Notifications Notify "'susssasa{sv}i'" Terminal 0 utilities-terminal \
        "'Build finished'" "'demo compiled in 42 s'" 0 0 4000
    hold 0.3
    pointer at:$rest to:1592,32:450 wait:50 click
    hold 0.45
    pointer at:1592,32 to:1578,106:250 wait:50 click
    hold 0.35
    pointer at:1578,106 to:558,158:550 wait:60 click
    hold 0.3
    pointer at:558,158 to:556,160:60 click
    hold 0.25
}

scene_updates() {
    pointer at:556,160 to:1179,636:500 wait:50 click to:$rest:350
    hold 0.2
    typing 123456
    hold 0.1
    key ret
    hold 0.1
    guest 'while as-tester systemctl --user -q is-active system-update.service; do sleep 0.05; done'
    hold 1
    pointer at:$rest to:1723,83:400 wait:50 click
}

# One move without a stop: the card is let go on the way, and slides into place while the pointer
# goes on.
scene_overview() {
    ipc overview show
    pointer at:1723,83 to:700,470:550 down curve:1020,397:1080,322:880,245:1000 up to:$rest:550 key:esc
    hold 0.3
}

scene_lock() {
    ipc lock lock
    hold 0.3
    # The lock covers the desktop, so it can go back to how the loop starts.
    guest "$(declare -f reset_desktop refocus); reset_desktop $bin; refocus $bin > /dev/null 2>&1 &"
    typing 123456
    hold 0.2
    key ret
    # The touch wait (touch_delay_ms in guest-setup.sh), the check and the fade out, then the desktop.
    hold 1.5
}

# Both run in the guest.
reset_desktop() {
    as-tester hyprctl dispatch \
        'hl.dsp.window.move({ workspace = 2, follow = false, window = "class:^demo-notes$" })'
    as-tester "$1/deskshell" ipc media previous
}

# After an unlock Hyprland focuses what lies under the pointer, and that is only the wallpaper.
refocus() {
    while [[ $(as-tester "$1/deskshell" ipc lock isLocked) == true ]]; do sleep 0.02; done
    as-tester hyprctl dispatch 'hl.dsp.focus({ window = "class:^demo-terminal$" })'
}

# The first lock on a new wallpaper stays dark until its cache is built. Later ones do not.
ipc lock lock
sleep 1
typing 123456
key ret
guest "$(declare -f refocus); refocus $bin"

# The clock shows one minute from the first frame to the last.
guest 'date -s "$(date +%H:%M):01"'
pointer at:900,700 to:$rest:200

note "recording ${scenes[*]}"
python3 -I "$here/vnc-capture.py" $((5900 + slot)) "$work/capture.vcap" &
capture=$!
# The toasts of the setup are gone and its load has settled before the first frame.
sleep 4
mark start
hold 0.4
for scene in "${scenes[@]}"; do
    note "$scene"
    mark "scene $scene"
    "scene_$scene"
done
mark end
[[ $("$vm" ssh "$slot" as-tester "$bin/deskshell" ipc lock isLocked) == false ]] \
    || { echo "record: the session is still locked at the end" >&2; exit 1; }
kill "$capture"
wait "$capture" || true
capture=''

note "assembling"
python3 -I "$here/frames.py" "$work/capture.vcap" "$marks" "$fps" \
    | ffmpeg -loglevel error -f rawvideo -pixel_format bgr0 -video_size ${screen_w}x$screen_h -framerate "$fps" -i - \
        -c:v ffv1 "$work/demo.mkv"
filters="scale=$width:-2:flags=lanczos"
ffmpeg -loglevel error -i "$work/demo.mkv" -vf "$filters,palettegen=stats_mode=full" -y "$work/palette.png"
ffmpeg -loglevel error -i "$work/demo.mkv" -i "$work/palette.png" \
    -lavfi "${filters}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle" -loop 0 -y "$work/demo.gif"
note "$(du -h "$work/demo.gif" | cut -f1) before gifsicle"
# gifsicle runs in the guest, so the host does not need it.
"$vm" push "$slot" "$work/demo.gif" /tmp/demo/
guest gifsicle -O3 --lossy="$lossy" /tmp/demo/demo.gif -o /tmp/demo/small.gif
mkdir -p "$(dirname -- "$out")"
"$vm" pull "$slot" /tmp/demo/small.gif "$out"
"$vm" down "$slot"
slot=''
note "wrote $out ($(du -h "$out" | cut -f1))"
