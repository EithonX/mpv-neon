#Requires -Version 7.0
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Neon'),
    [switch]$IncludeShaderTest
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Run this validation on Windows with PowerShell 7.' }
$root = [IO.Path]::GetFullPath($InstallDir)
$mpv = Join-Path $root 'mpv.exe'
$ffmpeg = Join-Path $root 'ffmpeg.exe'
foreach ($exe in @($mpv, $ffmpeg)) {
    $item = Get-Item -LiteralPath $exe
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Expected a regular runtime executable.' }
}
$work = Join-Path ([IO.Path]::GetTempPath()) ('neon-gpu-' + [guid]::NewGuid().ToString('N'))
$reportPath = Join-Path (Get-Location).Path ('Neon-GPU-' + [guid]::NewGuid().ToString('N').Substring(0,8) + '.json')
$report = [ordered]@{ schema = 1; utc = [DateTime]::UtcNow.ToString('o'); status = 'incomplete'; phases = @() }
$active = $null
$script:testMode = 'lite'
function Run-Child([string]$File, [string[]]$Arguments, [int]$TimeoutSeconds) {
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $File
    $info.WorkingDirectory = $work
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true; $info.RedirectStandardError = $true
    $info.Environment.Clear()
    foreach ($key in @('SystemRoot','WINDIR','SystemDrive','PROCESSOR_ARCHITECTURE','USERPROFILE','LOCALAPPDATA','APPDATA')) {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($null -ne $value) { $info.Environment[$key] = $value }
    }
    # Explicit fresh application paths; the real user profile is never selected by mpv.
    foreach ($key in @('USERPROFILE','LOCALAPPDATA','APPDATA','TEMP','TMP','MPV_HOME')) { $info.Environment[$key] = $work }
    $info.Environment['NEON_GPU_VALIDATION_MODE'] = $script:testMode
    $info.Environment['NEON_PRIVATE'] = '1'; $info.Environment['NEON_OFFLINE'] = '1'
    $info.Environment['PATH'] = "$root;$env:SystemRoot\System32"
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $p = [Diagnostics.Process]::new(); $p.StartInfo = $info
    $script:active = $p
    $elapsed = [Diagnostics.Stopwatch]::StartNew()
    try {
        if (-not $p.Start()) { throw 'Could not start child.' }
        $stdout = $p.StandardOutput.ReadToEndAsync(); $stderr = $p.StandardError.ReadToEndAsync()
        while (-not $p.WaitForExit(100)) {
            if ($elapsed.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
                try { $p.Kill($true); [void]$p.WaitForExit(3000) } catch { }
                return @{ status = 'timeout'; seconds = [Math]::Round($elapsed.Elapsed.TotalSeconds,2) }
            }
        }
        return @{ status = $(if ($p.ExitCode -eq 0) {'ok'} else {'failed'}); exitCode = $p.ExitCode; seconds = [Math]::Round($elapsed.Elapsed.TotalSeconds,2) }
    } finally {
        try { if (-not $p.HasExited) { $p.Kill($true); [void]$p.WaitForExit(3000) } } catch { }
        $p.Dispose(); $script:active = $null
    }
}
$lua = @'
local utils = require('mp.utils')
local log = assert(io.open('trace.jsonl', 'w'))
local function write(row)
    log:write(utils.format_json(row)..'\n'); log:flush()
end
local function prop(name) return mp.get_property_native(name) end
local start, stage, stage_time, last_pts = nil, 0, 0, nil
local samples, count, start_drops, begin_pts = {}, 0, 0, nil
local geometry, paused_pos = {}, nil
local chroma_seen=false
local initial_width, initial_height, resize_changed=nil,nil,false
local function telemetry()
    local raw=prop('user-data/neon/state'); if type(raw)~='string' then return nil end
    return utils.parse_json(raw)
end
local function has_full_dialogue()
    local sid=prop('sid'); for _,track in ipairs(prop('track-list') or {}) do
        if track.type=='sub' and track.id==sid then return track.title=='Full Dialogue' end
    end
    return false
end
local function snap(label)
    local p = prop('osd-dimensions') or {}
    write({type='event', label=label, elapsed=start and mp.get_time()-start or 0,
        pts=prop('time-pos'), width=p.w, height=p.h, pause=prop('pause'),
        drops=prop('frame-drop-count'), decoder_drops=prop('decoder-frame-drop-count')})
end
local done=false
local function finish(reason)
    if done then return end; done=true
    table.sort(samples)
    write({type='summary', reason=reason, renderer=prop('current-vo'), api=prop('gpu-api'),
        hwdec=prop('hwdec-current'), observed=count, timing_samples=#samples,
        median_ms=samples[math.ceil(#samples/2)], p95_ms=samples[math.ceil(#samples*0.95)],
        chroma_seen=chroma_seen, resize_changed=resize_changed,
        drops=prop('frame-drop-count'), decoder_drops=prop('decoder-frame-drop-count'),
        elapsed=start and mp.get_time()-start or 0, final_pts=prop('time-pos')})
    log:close(); mp.commandv('quit', reason=='complete' and '0' or '2')
end
mp.add_forced_key_binding('ESC','cancel-validation',function() finish('cancelled') end)
mp.add_forced_key_binding('CLOSE_WIN','close-validation',function() finish('cancelled') end)
mp.register_event('file-loaded', function() start=mp.get_time(); stage_time=start; snap('loaded') end)
mp.register_event('end-file', function(e) if not done then finish('premature-end') end end)
mp.add_timeout(22,function() finish('internal-timeout') end)
mp.add_periodic_timer(0.02,function()
    if not start or done then return end
    local t=mp.get_time(); local pts=prop('time-pos')
    if stage==0 and t-stage_time>=3 then
        if not pts or pts<0.5 then finish('no-playback-progress'); return end
        local state=telemetry()
        if not state or not state.generation or state.generation<1 then finish('neon-telemetry-missing'); return end
        if not state.subtitles or state.subtitles.status~='applied' or not has_full_dialogue() then finish('subtitle-selection-failed'); return end
        write({type='event',label='neon-verified',generation=state.generation,subtitle_status=state.subtitles.status,full_dialogue=true})
        local d=prop('osd-dimensions') or {}; initial_width=d.w; initial_height=d.h
        snap('baseline-progress'); mp.commandv('script-message','neon-menu-open-standalone','playback'); paused_pos=pts; mp.set_property_bool('pause',true); stage=1; stage_time=t
    elseif stage==1 and t-stage_time>=0.6 then
        snap('paused')
        if prop('user-data/neon/pause-indicator-hidden') ~= true then finish('menu-ownership-missing'); return end
        mp.commandv('script-message','neon-menu-open-standalone','playback')
        if not pts or math.abs(pts-paused_pos)>0.25 then finish('pause-failed'); return end
        mp.set_property_bool('pause',false); mp.commandv('seek','6','absolute+exact'); stage=2; stage_time=t
    elseif stage==2 and t-stage_time>=2 then
        snap('seek-forward')
        if prop('user-data/neon/pause-indicator-hidden')==true then finish('menu-ownership-stuck'); return end
        if not pts or pts<6.1 then finish('seek-forward-failed'); return end
        mp.set_property_number('window-scale',1.25); stage=3; stage_time=t
    elseif stage==3 and t-stage_time>=2 then
        snap('resized'); local d=prop('osd-dimensions') or {}
        resize_changed=type(d.w)=='number' and type(d.h)=='number' and d.w>0 and d.h>0 and (d.w~=initial_width or d.h~=initial_height)
        mp.commandv('seek','2','absolute+exact'); stage=4; stage_time=t
    elseif stage==4 and t-stage_time>=2 then
        snap('seek-back'); if not pts or pts<2.1 or pts>5.5 then finish('seek-back-failed'); return end
        finish('complete'); return
    end
    if pts and pts~=last_pts and not prop('pause') then
        last_pts=pts; count=count+1
        local vp=prop('vo-passes'); local total=0
        if vp and vp.fresh and #vp.fresh>0 then
            for _,p in ipairs(vp.fresh) do
                if type(p.last)~='number' or p.last~=p.last or p.last<=0 or p.last==math.huge then return end
                total=total+p.last
                if type(p.desc)=='string' and p.desc:find('Chroma From Luma Prediction',1,true) then chroma_seen=true end
            end
            if total>0 and total<math.huge then samples[#samples+1]=total/1e6 end
        end
    end
end)
'@
try {
    [void][IO.Directory]::CreateDirectory($work)
    [IO.File]::WriteAllText((Join-Path $work 'probe.lua'),$lua,[Text.UTF8Encoding]::new($false))
    $scriptRoot = Join-Path $work 'scripts'
    $uiRoot = Join-Path $scriptRoot 'neon_ui'
    [void][IO.Directory]::CreateDirectory($uiRoot)
    $config = "schema_version = 2`n[hardware]`ntier = 'lite'`n"
    [IO.File]::WriteAllText((Join-Path $work 'neon.toml'),$config,[Text.UTF8Encoding]::new($false))
    $srcRoot = Join-Path $root 'portable_config\scripts'
    $plugin=Join-Path $scriptRoot 'neon.dll'
    foreach ($name in @('neon.dll','neon_ui\main.lua','neon_ui\pages.lua','neon_ui\renderer.lua','neon_ui\widgets.lua','neon_ui\neon_i18n.lua')) {
        $source=Join-Path $srcRoot $name; $asset=Get-Item -LiteralPath $source
        if ($asset.PSIsContainer -or ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid installed Neon script.' }
        Copy-Item -LiteralPath $source -Destination (Join-Path $scriptRoot $name)
    }
    $fontRoot=Join-Path $work 'fonts'
    [void][IO.Directory]::CreateDirectory($fontRoot)
    foreach ($name in @('Inter-Regular.ttf','Inter-Medium.ttf','Inter-SemiBold.ttf','JetBrainsMono-Regular.ttf','JetBrainsMono-Medium.ttf')) {
        $source=Join-Path $root "portable_config\fonts\$name"
        $asset=Get-Item -LiteralPath $source
        if ($asset.PSIsContainer -or ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $asset.Length -le 0 -or $asset.Length -gt 8MB) { throw 'Invalid installed Neon text font.' }
        Copy-Item -LiteralPath $source -Destination (Join-Path $fontRoot $name)
    }
    [IO.File]::WriteAllText((Join-Path $work 'signs.srt'),"1`n00:00:00,000 --> 00:00:14,900`nSynthetic sign`n")
    [IO.File]::WriteAllText((Join-Path $work 'dialogue.srt'),"1`n00:00:00,000 --> 00:00:14,900`nSynthetic full dialogue`n")
    $shader = $null
    if ($IncludeShaderTest) {
        $source = Join-Path $root 'portable_config\shaders\CfL_Prediction_Lite.glsl'
        $asset = Get-Item -LiteralPath $source
        if ($asset.PSIsContainer -or ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid chroma shader asset.' }
        $expected = '159c1dad4daab10eddaae822a5d0fb0b94a38e85a2825fb7df9d7feb509ad4f7'
        if ((Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ne $expected) { throw 'Chroma shader differs from the verified Neon asset. No shader test run.' }
        $shader = Join-Path $work 'chroma.glsl'
        Copy-Item -LiteralPath $source -Destination $shader
        if ((Get-FileHash -LiteralPath $shader -Algorithm SHA256).Hash -ne $expected) { throw 'Shader copy did not match the pin.' }
    }
    foreach ($fps in @(24,60)) {
        $clip = Join-Path $work "pattern-$fps.mkv"
        Write-Host "Generating original 720p/$fps test pattern..."
        $gen = Run-Child $ffmpeg @('-nostdin','-v','error','-f','lavfi','-i',"testsrc2=size=1280x720:rate=$fps:duration=15",'-i',(Join-Path $work 'signs.srt'),'-i',(Join-Path $work 'dialogue.srt'),'-map','0:v','-map','1:s','-map','2:s','-metadata:s:s:0','title=Signs & Songs','-metadata:s:s:1','title=Full Dialogue','-metadata:s:s','language=eng','-c:s','srt','-an','-pix_fmt','yuv420p','-color_primaries','bt709','-color_trc','bt709','-colorspace','bt709','-c:v','libx264','-preset','ultrafast','-threads','2',$clip) 25
        if ($gen.status -ne 'ok') { $report.phases += @{ phase="generate-$fps"; child=$gen }; throw 'Synthetic clip generation failed or timed out.' }
        $modes = @('lite'); if ($fps -eq 24 -and $IncludeShaderTest) { $modes += 'chroma' }
        foreach ($mode in $modes) {
            Write-Host "Testing $mode at $fps fps. Esc in the test window cancels."
            Remove-Item -LiteralPath (Join-Path $work 'trace.jsonl') -ErrorAction SilentlyContinue
            $args = @('--no-config',"--config-dir=$work",'--load-scripts=no',"--script=$plugin","--script=$uiRoot","--script=$(Join-Path $work 'probe.lua')",'--no-terminal','--ytdl=no','--no-resume-playback','--no-save-position-on-quit','--audio=no','--vo=gpu-next','--gpu-api=d3d11','--gpu-context=d3d11','--hwdec=auto-safe','--window-scale=0.8','--force-window=yes','--gpu-shader-cache=no','--icc-profile-auto=no','--title=Neon isolated GPU validation')
            if ($mode -eq 'chroma') { $args += "--glsl-shaders=$shader" }
            $script:testMode=$mode
            $child = Run-Child $mpv ($args + @('--',$clip)) 25
            $trace = @(); $traceFile=Join-Path $work 'trace.jsonl'
            if (Test-Path -LiteralPath $traceFile) {
                foreach ($line in Get-Content -LiteralPath $traceFile) {
                    try { $trace += ($line | ConvertFrom-Json -AsHashtable -ErrorAction Stop) } catch { }
                }
            }
            $summary = @($trace | Where-Object { $_.type -eq 'summary' } | Select-Object -Last 1)
            $report.phases += @{ phase="$mode-$fps"; child=$child; trace=$trace }
            if ($summary.Count -gt 0 -and $summary[0].reason -eq 'cancelled') { $report.status='cancelled'; throw 'Validation cancelled.' }
            if ($child.status -ne 'ok' -or $summary.Count -ne 1 -or $summary[0].reason -ne 'complete') { throw "Test did not complete: $mode-$fps ($($child.status))." }
            $last = $summary[0]
            if ($mode -eq 'chroma' -and -not $last.chroma_seen) { throw 'Chroma render pass was not observed; shader test is inconclusive.' }
            if (-not $last.resize_changed) { throw 'Window resize was not observed; resize validation is inconclusive.' }
            if ($last.timing_samples -lt 20) { throw "Insufficient actual render timing observations: $mode-$fps." }
            Write-Host ("  {0} observations, median {1:N2} ms, p95 {2:N2} ms, drops {3}" -f $last.timing_samples,$last.median_ms,$last.p95_ms,$last.drops)
        }
    }
    $report.status='complete'
} catch {
    if ($report.status -ne 'cancelled') { $report.status='failed' }
    Write-Warning $_.Exception.Message
} finally {
    try { if ($null -ne $active -and -not $active.HasExited) { $active.Kill($true); [void]$active.WaitForExit(3000) } } catch { }
    try { $report | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $reportPath -Encoding utf8 } finally {
        if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
    }
    Write-Host "Local report: $reportPath"
    Write-Host "Result: $($report.status). No settings changed; this is not a calibration recommendation."
}
if ($report.status -ne 'complete') { exit 1 }
