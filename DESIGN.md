# Neon Visual Design

Neon's on-screen interface is rendered through mpv's libass OSD overlay (`ui/neon_ui/`). Overlays stay hidden during playback unless explicitly summoned or showing a transient skip pill.

## Palette and Surface Hierarchy

Panels use dark charcoal surfaces paired with a warm amber focus accent (`#FF8232`) and 1 px hairline borders so labels remain readable over both dark letterbox bars and bright scenes. Token values match `ui/neon_ui/renderer.lua` and `neon.toml`.

| Token | Hex (RGB) | Usage |
| :--- | :--- | :--- |
| Panel (`panel`) | `#121214` | Primary menu panels, search modal, idle hub, ModernZ OSC background |
| Surface (`surface`) | `#1A1A1E` | Input fields, selected hub row |
| Hover (`hover`) | `#1F1F24` | Hovered menu row highlight |
| Selection (`selection`) | `#24242A` | Selected menu row fill, neutral grey |
| Border (`border`) | `#2C2C34` | 1 px panel hairline stroke, separators, progress track background |
| Text (`text`) | `#F3F3F5` | Menu titles, active items, dialogue matches, HUD telemetry |
| Muted (`muted`) | `#A3A3AD` | Section headers, disabled items, time hints |
| Value (`value`) | `#C9C9D1` | Menu values |
| Accent (`accent`) | `#FF8232` | Seekbar, selection indicator, focus and deliberate highlights |
| Shadow (`shadow`) | `#08080A` | Single elevation shadow beneath panels and pills |

The configured `ui.accent_color` replaces the default accent. The selection surface stays fixed. The idle hub backdrop is opaque (`#0B0B0D`). Search accepts text keys, limits queries to 512 UTF-8 bytes and removes one code point per Backspace. File transitions close both overlays.

## Contrast Targets

- Primary text (`#F3F3F5`) over Panel (`#121214`) has approximately 16.9:1 contrast.
- Muted text (`#A3A3AD`) over Panel (`#121214`) has approximately 7.5:1 contrast.
- Accent Amber (`#FF8232`) and Panel (`#121214`) have approximately 7.6:1 contrast.

## Typography

- **UI labels and dialogue search:** Inter (`v4.1`).
- **Telemetry HUD, timecodes, pills, and BPP metrics:** JetBrains Mono (`v2.304`) with tabular numerals.
- **Scale:** 1080p design sizes (menu rows 44 px, items 19 px, values 17 px, HUD 13 px), scaled by `clamp(osd_h / 1080, 0.75, 1.6)`.

## Interface Rules

- **Transient overlays:** Status notices expire even while paused. Skip pills use a bounded visible-time budget; the Render HUD stays visible only when explicitly enabled and no modal owns the screen. A paused indicator is restored only while actually paused. Player controls yield to Neon menus, search, input and the lock state.
- **Navigation:** Context menus cascade left or right beside their immediate parent when space permits, retiring only obstructed older panels while preserving their navigation path. Narrow windows use guarded hover or click/keyboard drill-down with a clickable back affordance; a stationary pointer cannot activate a newly exposed row. Choices open on their active value; toggles show both states without shifting labels. Very small PiP windows keep playback controls available; menus and search ask the viewer to enlarge the window rather than clip actions.
- **Direct property binding:** Every menu row, toggle, and widget button maps to a real mpv property or `neon` plugin command.
- **Bounded text and redraws:** Long titles and subtitle lines truncate on UTF-8 boundaries or scroll via a bounded width cache (4096 entries); the marquee timer only redraws when the selected row overflows.
- **No Lua subprocesses:** Network requests, subtitle extraction, and clip export run on separate Rust worker threads. Lua renders `user-data/neon/*` state and dispatches user actions via `script-message`.


## Manager and Settings

Neon uses a native desktop preferences window and a terminal manager. The
visual language is shared: restrained contrast, a warm accent, neutral
surfaces and noticeable focus. Use plain text output when no terminal
interactions are available. Machine-readable output must contain only data.

Show the result before technical detail. Distinguish requested, applied,
unknown and failed. A destructive command previews its target and scope before
requiring consent. A preference change is a draft until the user applies it.
No permanent process is required for Settings.
