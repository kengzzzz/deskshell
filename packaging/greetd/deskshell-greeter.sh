#!/bin/sh
# greetd's default_session command. It runs the greeter's own Hyprland, which runs deskshell-greeter,
# and shows a retry prompt on the VT when the greeter never came up or exited without a login.
greeter=${DESKSHELL_GREETER:-/usr/bin/deskshell-greeter}
config=${DESKSHELL_GREETER_HYPRLAND:-/etc/greetd/deskshell-hyprland.lua}
ready="$XDG_RUNTIME_DIR/deskshell-greeter-ready"
launched="$XDG_RUNTIME_DIR/deskshell-greeter-launched"
drm=/sys/class/drm

# The Hyprland config starts the greeter from this.
export DESKSHELL_GREETER="$greeter"
export HYPRLAND_NO_RT=1
export HYPRLAND_NO_SD_VARS=1
export XDG_CACHE_HOME=/var/cache/deskshell-greeter
export XDG_STATE_HOME=/var/cache/deskshell-greeter
export XDG_DATA_HOME=/var/cache/deskshell-greeter

# A GPU driver that loads from udev can lose the race with greetd at boot.
i=0
while [ "$i" -lt 50 ]; do
    set -- /dev/dri/renderD*
    [ -e "$1" ] && break
    sleep 0.2
    i=$((i + 1))
done

# greetd sends SIGTERM only to this shell when the greeter is slow to exit after a
# login, and SIGKILL 5 s later, so pass it on instead of orphaning the compositor.
trap 'stopped=1; kill -TERM "$pid" 2>/dev/null; (sleep 3; kill -KILL "$pid" 2>/dev/null) &' TERM HUP
# Ctrl+C or Ctrl+\ at the retry prompt must not end the greeter.
trap '' INT QUIT TSTP

# greetd keeps a dead greeter's half finished login, and the next greeter would read its replies.
# So a greeter starts only after a clean cancel-stale, which runs in the background for the TERM trap.
cancel_stale() {
    "$greeter" cancel-stale &
    pid=$!
    wait "$pid"
    status=$?
    # A trap interrupts wait with a status over 128 while the child still runs.
    while [ "$status" -gt 128 ] && kill -0 "$pid" 2>/dev/null; do
        wait "$pid"
        status=$?
    done
    return "$status"
}

monitors_off() {
    found=
    for connector in "$drm"/card*-*/status; do
        read -r state 2>/dev/null <"$connector" || continue
        [ "$state" = disconnected ] || return 1
        found=1
    done
    [ -n "$found" ]
}

# A hang before the greeter shows would hold the VT forever. A monitor still off at
# boot is no hang, so seconds with every connector disconnected do not count.
hang_guard() {
    left=30
    while [ "$left" -gt 0 ]; do
        sleep 1
        [ -e "$ready" ] && return 0
        kill -0 "$1" 2>/dev/null || return 0
        monitors_off || left=$((left - 1))
    done
    kill -TERM "$1" 2>/dev/null
    sleep 3
    kill -KILL "$1" 2>/dev/null
}

# The VT shows between the greeter and the session, so it takes the greeter's colour with no cursor.
blank_vt() {
    printf '\033]P00d0e14\033[?25l\033[2J\033[H'
}

run_greeter() {
    blank_vt
    rm -f "$ready" "$launched"
    systemd-cat --identifier=deskshell-greeter Hyprland -c "$config" <&0 &
    pid=$!

    hang_guard "$pid" &
    guard=$!

    while kill -0 "$pid" 2>/dev/null; do
        wait "$pid"
    done
    kill "$guard" 2>/dev/null
}

# The greeter never came up, crashed or was closed with Ctrl+Alt+Backspace. Exiting would make
# greetd exit and restart until systemd gives up, so wait on the VT and try again.
while :; do
    if cancel_stale; then
        [ -n "${stopped:-}" ] && exit 0
        run_greeter
        [ -e "$launched" ] || [ -n "${stopped:-}" ] && exit 0
        problem="The deskshell greeter did not start."
    else
        [ -n "${stopped:-}" ] && exit 0
        problem="greetd did not answer, so the greeter did not start."
    fi
    printf '\033[?25h\033[2J\033[H%s\n\n%s\n%s\n%s\n' \
        "$problem" \
        "Press Enter to try again." \
        "Ctrl+Alt+F2 opens a text login." \
        "Logs: journalctl -b -t deskshell-greeter"
    read -r _ || sleep 1
    [ -n "${stopped:-}" ] && exit 0
done
