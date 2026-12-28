hl.monitor({
    output   = "",
    mode     = "1760x800@60",
    position = "auto",
    scale    = 1,
})

hl.config({
    ecosystem = {
        no_update_news  = true,
        no_donation_nag = true,
    },
    misc = {
        disable_hyprland_logo           = true,
        disable_splash_rendering        = true,
        disable_hyprland_guiutils_check = true,
        disable_watchdog_warning        = true,
        allow_session_lock_restore      = true,
        background_color                = 0xff0a0f2a,
    },
    general = {
        gaps_in     = 6,
        gaps_out    = { top = 4, right = 12, bottom = 12, left = 12 },
        border_size = 1,
        col = {
            active_border   = "rgba(8aa4ffcc)",
            inactive_border = "rgba(ffffff22)",
        },
    },
    decoration = {
        rounding = 12,
        blur = {
            enabled            = true,
            size               = 8,
            passes             = 3,
            new_optimizations  = true,
            ignore_opacity     = true,
            xray               = true,
            popups             = true,
            popups_ignorealpha = 0.2,
        },
        shadow = { enabled = false },
    },
    animations = {
        enabled = true,
    },
    cursor = {
        no_warps = true,
    },
    input = {
        follow_mouse = 2,
    },
})

hl.env("XCURSOR_THEME", "Adwaita")
hl.env("XCURSOR_SIZE", "32")

hl.curve("easeOutExpo", { type = "bezier", points = { {0.16, 1}, {0.3, 1} } })
hl.animation({ leaf = "windows",  enabled = true, speed = 4, bezier = "easeOutExpo", style = "popin 90%" })
hl.animation({ leaf = "fade",     enabled = true, speed = 2, bezier = "easeOutExpo" })
hl.animation({ leaf = "layersIn", enabled = false })

hl.layer_rule({
    name  = "deskshell-glass",
    match = { namespace = "^(deskshell-(bar|bar-tooltip|tray-menu|osd|hub|calendar|media|toasts|overlay|launcher|updates))$" },

    blur         = true,
    blur_popups  = true,
    ignore_alpha = 0.2,
})

-- The overview orders its cards by x, so the notes sit between two windows on both workspaces.
local function place(class, workspace, x, y, width, height)
    hl.window_rule({
        name  = class,
        match = { class = "^" .. class .. "$" },

        workspace = workspace .. " silent",
        float     = true,
        size      = width .. " " .. height,
        move      = x .. " " .. y,
    })
end
place("demo-terminal", 1, 110, 150, 560, 260)
place("demo-files", 1, 1210, 390, 400, 270)
place("demo-editor", 2, 90, 120, 560, 330)
place("demo-notes", 2, 760, 130, 420, 280)
place("demo-photos", 2, 1230, 150, 450, 300)

hl.on("hyprland.start", function()
    hl.exec_cmd("wayvnc -r -f 60 0.0.0.0 5900")
end)
