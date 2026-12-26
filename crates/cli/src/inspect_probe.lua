local mp = require("mp")
local utils = require("mp.utils")

-- Explicitly loaded by the manager in an isolated, paused, null-output mpv.
mp.register_event("file-loaded", function()
    mp.add_timeout(0.15, function()
        local metadata = {
            track = mp.get_property_native("track-list"),
            chapters = mp.get_property_native("chapter-list"),
            duration = mp.get_property_number("duration"),
            params = mp.get_property_native("video-params"),
            fps = mp.get_property_number("container-fps"),
            bitrate = mp.get_property_number("video-bitrate"),
        }
        local json = utils.format_json(metadata)
        if json then
            io.stdout:write("NEON_INSPECT " .. json .. "\n")
            io.stdout:flush()
            mp.commandv("quit", "0")
        else
            mp.commandv("quit", "1")
        end
    end)
end)
