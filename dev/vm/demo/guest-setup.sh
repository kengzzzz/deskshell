#!/bin/sh
# Runs as root in a dev/vm guest: sets up the demo desktop. BIN is the shared build dir.
set -eu
[ "$(cat /etc/hostname)" = deskshell-vm ] || exit 2
BIN=$1
h=/home/tester

cp /etc/pam.d/deskshell-test /etc/pam.d/login
sed -i 's/^touch_delay_ms=.*/touch_delay_ms=1000/' /etc/fakeu2f.conf
# The fake key never reports a touch wait on its hidraw node, so the shell and the lock get the
# touch view only when they cannot open the node.
echo 'KERNEL=="hidraw*", TAG-="uaccess"' > /etc/udev/rules.d/72-demo.rules
udevadm control --reload
timedatectl set-ntp false
date -s "$(date +%F) 21:34:00" > /dev/null

install -d -o tester -g tester $h/.config $h/.config/deskshell \
    $h/.config/foot $h/.config/pipewire $h/.config/pipewire/pipewire.conf.d $h/.config/systemd $h/.config/systemd/user $h/.local $h/.local/share \
    $h/.local/share/applications
install -o tester -g tester -m 644 /tmp/demo/wallpaper.png $h/.config/deskshell/wallpaper.png
install -o tester -g tester -m 644 /tmp/demo/hyprland.lua $h/.config/hypr/hyprland.lua
printf '[icons]\ntheme = "Papirus-Dark"\n' > $h/.config/deskshell/theme.toml
cat > $h/.config/foot/foot.ini <<'EOF'
font=JetBrainsMono Nerd Font:size=12
pad=14x12

[colors-dark]
alpha=0.82
background=10142b
foreground=d8dcf0
EOF
cat > $h/.config/pipewire/pipewire.conf.d/demo.conf <<'EOF'
context.objects = [
    { factory = adapter args = {
        factory.name = support.null-audio-sink node.name = headphones node.description = "Headphones"
        media.class = Audio/Sink audio.position = [ FL FR ] priority.session = 1100
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink node.name = speakers node.description = "Speakers"
        media.class = Audio/Sink audio.position = [ FL FR ] priority.session = 1000
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink node.name = microphone node.description = "Microphone"
        media.class = Audio/Source/Virtual audio.position = [ MONO ]
    } }
]
EOF

app() {
    printf '[Desktop Entry]\nType=Application\nName=%s\nComment=%s\nExec=foot\nIcon=%s\nCategories=%s;\n' \
        "$2" "$3" "$4" "$5" > "$h/.local/share/applications/demo-$1.desktop"
}
app files "Files" "Browse your files" system-file-manager "System;FileManager"
app editor "Text Editor" "Edit text files" accessories-text-editor "Utility;TextEditor"
app notes "Notes" "Keep short notes" accessories-notes "Utility;TextEditor"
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

cat > $h/show.sh <<'EOF'
#!/bin/sh
# Shows a file as a window of its own, with \e for the escape character. foot drops a picture
# that comes before the window has its size.
[ "${1##*/}" = terminal.txt ] || printf '\033[?25l'
if [ "${1##*.}" = six ]; then sleep 1 && cat "$1"; else printf '%b' "$(cat "$1")"; fi
exec sleep infinity
EOF
cat > $h/terminal.txt <<'EOF'
\e[1;34m~/demo\e[0m \e[1;32m$\e[0m cargo build --release
\e[1;32m   Compiling\e[0m demo-core v0.1.0
\e[1;32m   Compiling\e[0m demo-net v0.1.0
\e[1;32m   Compiling\e[0m demo-ui v0.1.0
\e[1;32m   Compiling\e[0m demo v0.1.0
\e[1;32m    Finished\e[0m release profile in 42 s
\e[1;34m~/demo\e[0m \e[1;32m$ \e[0m
EOF
cat > $h/files.txt <<'EOF'
\e[1;34mDocuments\e[0m
\e[90m├─\e[0m \e[1;34mletters\e[0m
\e[90m├─\e[0m \e[1;34mrecipes\e[0m
\e[90m│  ├─\e[0m bread.md
\e[90m│  └─\e[0m soup.md
\e[90m└─\e[0m plan.md
\e[1;34mMusic\e[0m
\e[1;34mPictures\e[0m
\e[90m├─\e[0m \e[35mlake.jpg\e[0m
\e[90m└─\e[0m \e[35mstars.jpg\e[0m
EOF
cat > $h/editor.txt <<'EOF'
\e[90m 1\e[0m \e[35muse\e[0m std::time::Duration;
\e[90m 2\e[0m
\e[90m 3\e[0m \e[90m// How long a card glides.\e[0m
\e[90m 4\e[0m \e[35mconst\e[0m GLIDE: \e[33mDuration\e[0m =
\e[90m 5\e[0m     Duration::from_millis(\e[36m220\e[0m);
\e[90m 6\e[0m
\e[90m 7\e[0m \e[35mfn\e[0m \e[34mmain\e[0m() {
\e[90m 8\e[0m     \e[35mlet\e[0m cards = \e[34mload\e[0m();
\e[90m 9\e[0m     \e[35mfor\e[0m card \e[35min\e[0m &cards {
\e[90m10\e[0m         card.\e[34mglide\e[0m(GLIDE);
\e[90m11\e[0m     }
\e[90m12\e[0m }
EOF
cat > $h/notes.txt <<'EOF'
\e[1mWeekend plan\e[0m

\e[32m✓\e[0m water the plants
\e[32m✓\e[0m finish chapter four
\e[90m○\e[0m fix the bike
\e[90m○\e[0m bake bread
\e[90m○\e[0m watch the stars
EOF
chmod 755 $h/show.sh
chown -R tester:tester $h/.config $h/.local $h/show.sh $h/*.txt

# Four made-up packages wait in a repository of the guest. Real updates are ignored.
pending=$(pacman -Qqu | tr '\n' ' ') || true
repo=/srv/demo
mkdir -p $repo/core $repo/extra $repo/demo
cp /var/lib/pacman/sync/core.db $repo/core/
cp /var/lib/pacman/sync/extra.db $repo/extra/
package() {
    dir=$(mktemp -d)
    printf 'pkgname = %s\npkgbase = %s\npkgver = %s-1\npkgdesc = Made up for the demo\nurl = https://example.org\n' \
        "$1" "$1" "$2" > "$dir/.PKGINFO"
    printf 'builddate = 1700000000\npackager = Demo\nsize = 4096\narch = any\n' >> "$dir/.PKGINFO"
    printf 'post_upgrade() {\n    sleep 0.4\n}\n' > "$dir/.INSTALL"
    install -d "$dir/usr/share/$1"
    echo "$2" > "$dir/usr/share/$1/version"
    bsdtar -C "$dir" --zstd -cf "$3/$1-$2-1-any.pkg.tar.zst" .PKGINFO .INSTALL usr
}
old=$(mktemp -d)
for entry in demo-kernel:7.4.1:7.4.2 demo-fonts:2.3:2.4 demo-icons:48.0:48.1 demo-tools:1.9:2.0; do
    name=${entry%%:*}
    versions=${entry#*:}
    package "$name" "${versions%:*}" "$old"
    package "$name" "${versions#*:}" $repo/demo
done
pacman -U --noconfirm "$old"/*.pkg.tar.zst
repo-add -q $repo/demo/demo.db.tar.gz $repo/demo/*.pkg.tar.zst
systemd-run --quiet --unit=demo-mirror python3 -m http.server --bind 127.0.0.1 --directory $repo 8099
sed -i '/^\[core\]/,$d; /^NoProgressBar/d' /etc/pacman.conf
sed -i "s/^\[options\]/&\nIgnorePkg = $pending/" /etc/pacman.conf
for name in core extra demo; do
    printf '[%s]\nSigLevel = Never\nServer = http://127.0.0.1:8099/%s\n' $name $name >> /etc/pacman.conf
done
rm -f /var/lib/pacman/sync/*
for _ in $(seq 50); do pacman -Sy > /dev/null 2>&1 && break; sleep 0.1; done
cp /etc/pam.d/deskshell-test /etc/pam.d/sudo
echo 'tester ALL=(ALL) ALL' > /etc/sudoers.d/tester
chmod 440 /etc/sudoers.d/tester
ln -s "$BIN/deskshell" /usr/bin/deskshell
install -Dm755 /tmp/demo/update-askpass /usr/lib/deskshell/update-askpass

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

# Early, so that their toasts are gone when the recording starts.
notify() {
    t busctl --user call org.freedesktop.Notifications /org/freedesktop/Notifications org.freedesktop.Notifications \
        Notify 'susssasa{sv}i' "$1" 0 "$2" "$3" "$4" 0 0 1000 > /dev/null
}
notify Backup drive-harddisk "Backup complete" "128 files copied"
notify Calendar x-office-calendar "Book club" "Tomorrow at 18:00"

t pactl set-default-sink headphones
t pactl set-sink-volume headphones 64%
t pactl set-source-volume microphone 80%

# Two simulated radios: one is the access point of three made-up networks, the other joins it.
modprobe mac80211_hwsim radios=2
printf '[keyfile]\nunmanaged-devices=interface-name:enp0s1;interface-name:wlan1*\n' > /etc/NetworkManager/conf.d/demo.conf
{
    printf 'interface=wlan1\ndriver=nl80211\nhw_mode=g\nchannel=6\n'
    printf 'ssid=Home\nwpa=2\nwpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase=made-up-phrase\n'
    printf 'bss=wlan1_1\nssid=Library\n'
    printf 'bss=wlan1_2\nssid=Cafe\nwpa=2\nwpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase=made-up-phrase\n'
} > /tmp/demo/hostapd.conf
hostapd -B /tmp/demo/hostapd.conf > /dev/null
systemctl start NetworkManager
nmcli connection add type wifi ifname wlan0 con-name Home ssid Home wifi-sec.key-mgmt wpa-psk \
    wifi-sec.psk made-up-phrase ipv4.method manual ipv4.addresses 192.0.2.10/24 ipv6.method disabled > /dev/null
for _ in $(seq 20); do nmcli --wait 10 connection up Home > /dev/null 2>&1 && break; sleep 0.5; done
nmcli -t device | grep -q '^wlan0:wifi:connected'

t systemd-run --user --quiet --unit=demo-player "$BIN/examples/media_guest_player" --name Music \
    --track "Evening Study" "Sample Artist" file:///tmp/demo/cover1.png \
    --track "Slow Tide" "Example Ensemble" file:///tmp/demo/cover2.png

win() {
    n=$(t hyprctl -j clients | grep -c '"address"') || true
    t hyprctl dispatch "hl.dsp.exec_cmd(\"foot -a demo-$1 -T '$2' ${4:-} $h/show.sh $3\")" > /dev/null
    for _ in $(seq 50); do [ "$(t hyprctl -j clients | grep -c '"address"')" -gt "$n" ] && return; sleep 0.1; done
    echo "window $1 did not open" >&2
    exit 1
}
win editor main.rs $h/editor.txt
win notes "Weekend plan" $h/notes.txt
win photos lake.jpg /tmp/demo/photo.six "-o pad=0x0 -o font=monospace:size=3"
win files Files $h/files.txt
win terminal Terminal $h/terminal.txt
echo setup done
