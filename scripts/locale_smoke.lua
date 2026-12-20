package.path = "ui/neon_ui/?.lua;" .. package.path
package.loaded["mp.assdraw"] = {}
local media = { {filename = "/media/Video.mkv", title = "Audio"} }
package.loaded.mp = {
    observe_property = function() end,
    get_property = function(_, default) return default end,
    get_property_bool = function(_, default) return default end,
    get_property_number = function(_, default) return default end,
    get_property_native = function(key)
        if key == "playlist" then return media end
        if key == "track-list" or key == "chapter-list" then return {} end
    end,
}
local T = require "neon_i18n"
assert(T("Update available · neon update"):find("Actualización"))
assert(T("missing") == "missing")
assert(string.format(T("Delay %+d ms"), -25) == "Desfase -25 ms")
local pages = require "pages"
local root = pages.build_page("root", {})
assert(root.items[1].label == "Lista de reproducción" and root.items[1].submenu == "playlist")
assert(pages.build_page("playlist", {}).items[1].label == "Audio")
assert(pages.build_page("sub_secondary", {}).title == "SUBTÍTULO SECUNDARIO")
print("Spanish menu checks passed")
