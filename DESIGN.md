# Neon Visual Design

Neon's on-screen interface is rendered through mpv's libass OSD overlay (`ui/neon_ui/`). Overlays stay hidden during playback unless explicitly summoned or showing a transient skip pill.

## Palette and Surface Hierarchy

Panels use graphite surfaces, an optional warm amber focus accent (default `#FF8232`), and a single hairline edge. Video is the primary surface; controls and menus only occupy space when needed. Token values match `ui/neon_ui/renderer.lua` and `neon.toml`.

| Token | Hex (RGB) | Usage |
| :--- | :--- | :--- |
| Panel (`panel`) | `#151617` | Primary menu panels, search modal, notices |
| Surface (`surface`) | `#252627` | Input fields, secondary controls |
| Hover (`hover`) | `#303132` | Hovered menu row highlight |
| Selection (`selection`) | `#2B2D2E` | Selected menu row fill, neutral grey |
| Border (`border`) | `#313335` | 1 px panel hairline stroke, separators, progress track background |
| Text (`text`) | `#F1F1EF` | Menu titles, active items, dialogue matches, HUD telemetry |
| Muted (`muted`) | `#A6AAAD` | Section headers, time hints |
| Disabled (`disabled`) | `#858A8E` | Unavailable commands |
| Backdrop (`backdrop`) | `#0C0D0E` | Idle backdrop and ModernZ background tone |
| Value (`value`) | `#C9CDCF` | Menu values |
| Accent (`accent`) | `#FF8232` | Seekbar, selection indicator, focus and deliberate highlights |
| Shadow (`shadow`) | `#08090A` | Single elevation shadow beneath panels and pills |

The configured `ui.accent_color` replaces the default accent. The selection surface stays fixed; custom accents must not be the only cue for state or make matching text unreadable. The idle hub backdrop is opaque (`#0C0D0E`). Search accepts text keys, limits queries to 512 UTF-8 bytes and removes one code point per Backspace. File transitions close both overlays.

## Contrast Targets

- Primary text (`#F1F1EF`) over Panel (`#151617`) has approximately 16.0:1 contrast.
- Muted text (`#A6AAAD`) over Panel (`#151617`) has approximately 7.7:1 contrast.
- Accent Amber (`#FF8232`) and Panel (`#151617`) have approximately 7.3:1 contrast.

## Typography

- **UI labels and dialogue search:** Inter (`v4.1`).
- **Telemetry HUD, timecodes, pills, and BPP metrics:** JetBrains Mono (`v2.304`) with tabular numerals.
- **Scale:** 1080p design sizes (menu rows 44 px, items 19 px, values 17 px, HUD 13 px), scaled by `clamp(osd_h / 1080, 0.75, 1.6)`.

## Interface Rules

- **Home:** Open a file or URL and resume recent media are the only primary jobs. Wide windows place the action column beside recent entries; compact windows recompose actions above recents. History respects privacy and remains capped. A failing open uses a fixed message lane so actions do not move.
- **Playback controller:** ModernZ remains an unmodified, pinned upstream asset. Only supported generated options select colors, sizes, opacity, and hover/fade behavior. Reveal is immediate; the brief fade-out is interruptible. Modal ownership still hides the controller and clears its input and margins immediately. No new recurring animation or replacement OSC.
- **Transient overlays:** Status notices expire even while paused. Skip pills use a bounded visible-time budget; the Render HUD stays visible only when explicitly enabled and no modal owns the screen. A paused indicator is restored only while actually paused. Player controls yield to Neon menus, search, input and the lock state.
- **Navigation:** Context menus cascade left or right beside their immediate parent when space permits, retiring only obstructed older panels while preserving their navigation path. Narrow windows use guarded hover or click/keyboard drill-down with a clickable back affordance; a stationary pointer cannot activate a newly exposed row. Choices open on their active value; toggles show both states without shifting labels. Very small PiP windows keep playback controls available; menus and search ask the viewer to enlarge the window rather than clip actions.
- **Direct property binding:** Every menu row, toggle, and widget button maps to a real mpv property or `neon` plugin command.
- **Bounded text and redraws:** Long titles and subtitle lines truncate on UTF-8 boundaries or scroll via a bounded width cache (4096 entries); the marquee timer only redraws when the selected row overflows.
- **No Lua subprocesses:** Network requests, subtitle extraction, and clip export run on separate Rust worker threads. Lua renders `user-data/neon/*` state and dispatches user actions via `script-message`.


## Manager and Settings

Neon uses a native desktop preferences window and a terminal manager. The
visual language is shared: task-oriented hierarchy, legible contrast, neutral
surfaces and visible focus. Preferences use compact rows and semantic groups,
contextual help, truthful calibration evidence, and a stable draft footer.
About uses the existing mpv artwork and actual project and installation details.
Smaller windows offer a section selector without losing Settings search.
Use plain text output when no terminal interactions are available.
Machine-readable output must contain only data.

Show the result before technical detail. Distinguish requested, applied,
unknown and failed. A destructive command previews its target and scope before
requiring consent. A preference change is a draft until the user applies it.
No permanent process is required for Settings.
