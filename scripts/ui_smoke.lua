package.path = "ui/neon_ui/?.lua;" .. package.path
for _,name in ipairs({"main","pages","renderer","widgets"}) do
    assert(loadfile("ui/neon_ui/"..name..".lua"))
end
package.loaded["mp.assdraw"]={}
local R=require "renderer"
local p={x=200,y=20,w=100,h=100}
local left={x=96,y=45,w=100,h=150}
local right={x=304,y=45,w=100,h=150}
assert(R.point_in_corridor(198,70,p,left))
assert(not R.point_in_corridor(120,70,p,left))
assert(R.point_in_corridor(302,70,p,right))
assert(not R.point_in_corridor(250,70,p,right))
local handlers,keys,events={}, {}, {}
local function noop()end
local last={}
local timer
package.loaded["mp"]={
 create_osd_overlay=function()return {update=noop,remove=noop}end,
 register_script_message=function(n,f)handlers[n]=f end,
 register_event=function(n,f)events[n]=f end,
 add_key_binding=noop, observe_property=noop,
 add_forced_key_binding=function(k,n,f)keys[n]=f end,
 remove_key_binding=function(n)keys[n]=nil end,
 get_osd_size=function()return 1280,720 end,
 get_property_bool=function()return false end,
 get_time=function()return 5 end,
 get_mouse_pos=function()return 20,25 end,
 add_timeout=function(t,f)timer=f return {kill=function()timer=nil end}end,
 commandv=function(...)last={...}end
}
package.loaded["mp.utils"]={}
package.loaded["pages"]={}
package.loaded["widgets"]={render_hud=function()return "" end,render_search_overlay=function()return "",{} end}
require "main"
handlers["neon-sub-search-toggle"]()
keys["neon-search-unicode"]({event="press",key_text="বাংলা界"})
keys["neon-search-bs"]()
assert(last[3]=="বাংলা")
events["file-loaded"]()
assert(not keys["neon-search-bs"] and not keys["neon-search-unicode"])
handlers["neon-primary-click"]()
assert(timer)
handlers["neon-primary-double"]()
assert(not timer and last[2]=="fullscreen")
events["end-file"]()
handlers["neon-primary-click"]()
events["start-file"]()
assert(not timer)
