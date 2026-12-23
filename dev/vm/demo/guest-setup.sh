#!/bin/sh
# Runs as root in a dev/vm guest: sets up the demo desktop. BIN is the shared build dir.
set -eu
[ "$(cat /etc/hostname)" = deskshell-vm ] || exit 2
BIN=$1
h=/home/tester

cp /etc/pam.d/deskshell-test /etc/pam.d/login
sed -i 's/^touch_delay_ms=.*/touch_delay_ms=1300/' /etc/fakeu2f.conf

install -d -o tester -g tester $h/.config $h/.config/deskshell \
    $h/.config/foot $h/.config/htop $h/.config/systemd $h/.config/systemd/user $h/.local $h/.local/share \
    $h/.local/share/applications
install -o tester -g tester -m 644 /tmp/demo/wallpaper.png $h/.config/deskshell/wallpaper.png
install -o tester -g tester -m 644 /tmp/demo/hyprland.lua $h/.config/hypr/hyprland.lua
printf '[icons]\ntheme = "Papirus-Dark"\n' > $h/.config/deskshell/theme.toml
cat > $h/.config/foot/foot.ini <<'EOF'
font=DejaVu Sans Mono:size=10
pad=12x10

[colors-dark]
alpha=0.82
background=10142b
foreground=d8dcf0
EOF
printf 'hide_kernel_threads=1\nhide_userland_threads=1\nshow_program_path=0\ntree_view=1\n' > $h/.config/htop/htoprc

app() {
    printf '[Desktop Entry]\nType=Application\nName=%s\nComment=%s\nExec=foot\nIcon=%s\nCategories=%s;\n' \
        "$2" "$3" "$4" "$5" > "$h/.local/share/applications/demo-$1.desktop"
}
app files "Files" "Browse your files" system-file-manager "System;FileManager"
app editor "Text Editor" "Edit text files" accessories-text-editor "Utility;TextEditor"
app terminal "Terminal" "Use the command line" utilities-terminal "System;TerminalEmulator"
app music "Music" "Play your music" multimedia-audio-player "AudioVideo;Audio"
app settings "Settings" "Change system settings" preferences-system "Settings"
app browser "Web Browser" "Browse the web" web-browser "Network;WebBrowser"
app calculator "Calculator" "Do quick sums" accessories-calculator "Utility;Calculator"
app photos "Photos" "View your pictures" image-viewer "Graphics;Viewer"
app monitor "System Monitor" "See running tasks" utilities-system-monitor "System;Monitor"
for id in qv4l2 qvidcap; do
    printf '[Desktop Entry]\nType=Application\nName=%s\nHidden=true\n' "$id" > "$h/.local/share/applications/$id.desktop"
done

cat > $h/.config/systemd/user/deskshell-lock.service <<EOF
[Unit]
Description=deskshell session lock (demo guest)

[Service]
Type=notify
NotifyAccess=main
ExecStart=$BIN/deskshell-lock
Restart=on-failure
RestartSec=100ms
RestartPreventExitStatus=2 4
TimeoutStartSec=15
EOF

cat > $h/notes.txt <<'EOF'
Weekend plan

- water the plants
- finish chapter four
- call about the bike repair
- bake bread on Sunday
- back up the photo library
EOF
chown -R tester:tester $h/.config $h/.local $h/notes.txt

# Core isolation needs a CPU with one larger L3 cache, and the rights to limit both slices.
install -d /run/demo-l3 /etc/systemd/system/user@1000.service.d
last=$(($(nproc) - 1))
half=$(($(nproc) / 2))
echo 98304K > /run/demo-l3/size0
echo 32768K > /run/demo-l3/size1
echo "0-$((half - 1))" > /run/demo-l3/cpus0
echo "$half-$last" > /run/demo-l3/cpus1
for cpu in $(seq 0 "$last"); do
    cache=/sys/devices/system/cpu/cpu$cpu/cache/index3
    mount --bind "/run/demo-l3/size$((cpu / half))" "$cache/size"
    mount --bind "/run/demo-l3/cpus$((cpu / half))" "$cache/shared_cpu_list"
done
printf '[Service]\nDelegate=cpuset\n' > /etc/systemd/system/user@1000.service.d/cpuset.conf
cat > /etc/polkit-1/rules.d/50-demo.rules <<'EOF'
polkit.addRule(function(action, subject) {
    if (action.id == "org.freedesktop.systemd1.manage-units" &&
        action.lookup("unit") == "system-docker.slice" && subject.user == "tester") {
        return polkit.Result.YES;
    }
});
EOF
systemctl daemon-reload
systemctl stop user@1000.service

restart-session > /dev/null
wait-hyprland 30 > /dev/null
t() { as-tester "$@"; }
t systemctl --user daemon-reload
t systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE NODEVICE_SELECT XDG_CURRENT_DESKTOP
t systemd-run --user --quiet --unit=deskshell-wallpaper --slice=session.slice -p Type=notify -p NotifyAccess=main "$BIN/deskshell-wallpaper"
t systemd-run --user --quiet --unit=deskshell-demo --slice=session.slice -p StandardOutput=truncate:/tmp/shell.log \
    -p StandardError=append:/tmp/shell.log -E RUST_LOG=info "$BIN/deskshell"
for _ in $(seq 100); do t "$BIN/deskshell" ipc notifications count > /dev/null 2>&1 && break; sleep 0.1; done
t "$BIN/deskshell" ipc notifications count > /dev/null

win() {
    t hyprctl dispatch "hl.dsp.exec_cmd(\"$1\")" > /dev/null
    for _ in $(seq 50); do [ "$(t hyprctl -j clients | grep -c '"class": "foot"')" -ge "$2" ] && return; sleep 0.1; done
    echo "window $2 did not open" >&2
    exit 1
}
win "foot -T htop htop -u tester -d 30" 1
win "foot -T shell" 2
win "foot -T notes less /home/tester/notes.txt" 3
echo setup done
