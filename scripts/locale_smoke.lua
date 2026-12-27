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
local R = require "renderer"
local locale = (os.getenv("NEON_EXPECT_LANGUAGE") or os.getenv("NEON_LANGUAGE")):sub(1,2)
local expected = ({
    en={"Playlist","SECONDARY SUBTITLE","Delay -25 ms"},
    es={"Lista de reproducción","SUBTÍTULO SECUNDARIO","Desfase -25 ms"},
    bn={"প্লেলিস্ট","দ্বিতীয় সাবটাইটেল","বিলম্ব -25 ms"},
    hi={"प्लेलिस्ट","दूसरा सबटाइटल","विलंब -25 ms"},
})[locale]
assert(T("missing") == "missing")
assert(string.format(T("Delay %+d ms"), -25) == expected[3])
local language=({
    en={"Japanese","English","Portuguese"},
    bn={"জাপানি","ইংরেজি","পর্তুগিজ"},
    hi={"जापानी","अंग्रेज़ी","पुर्तगाली"},
    es={"Japonés","Inglés","Portugués"},
})[locale]
assert(R.language_name("JPN")==language[1] and R.language_name("eng")==language[2])
assert(R.language_name("por-BR")==language[3].." (BR)")
assert(R.language_name("qaa")=="QAA" and R.language_name("und")==nil)
assert(R.language_name("en://host") == nil and R.language_name("en--US")==nil)
local pages = require "pages"
local root = pages.build_page("root", {})
assert(root.items[1].label == expected[1] and root.items[1].submenu == "playlist")
assert(pages.build_page("playlist", {}).items[1].label == "Audio")
assert(pages.build_page("sub_secondary", {}).title == expected[2])
for _,cluster in ipairs({"ক্ষি","क्षि","é",string.char(240,159,145,169,226,128,141,240,159,146,187)}) do
    assert(R.utf8_truncate(cluster.."ab",2)==cluster.."…")
end
print(locale.." menu checks passed")
