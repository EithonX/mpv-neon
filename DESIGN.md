# Neon Visual Design

Neon's on-screen interface is rendered through mpv's libass OSD overlay (`ui/neon_ui/`). Overlays stay hidden during playback unless explicitly summoned or showing a transient skip pill.

## Palette and Surface Hierarchy

Panels use dark charcoal surfaces paired with a warm amber focus accent (`#FF8232`) and 1 px hairline borders so labels remain readable over both dark letterbox bars and bright scenes. Token values match `ui/neon_ui/renderer.lua` and `neon.toml`.

| Token | Hex (RGB) | Usage |
| :--- | :--- | :--- |
| Panel (`panel`) | `#121214` | Primary menu panels, search modal, idle hub, ModernZ OSC background |
| Surface (`surface`) | `#1A1A1E` | Default row background, input fields, action buttons |
| Hover (`hover`) | `#24242A` | Hovered menu row highlight |
| Selection (`selection`) | `#2B211A` | Active row fill paired with the 3 px amber focus rail |
| Border (`border`) | `#2C2C34` | 1 px panel hairline stroke, separators, progress track background |
| Text (`text`) | `#F3F3F5` | Menu titles, active items, dialogue matches, HUD telemetry |
| Muted (`muted`) | `#A3A3AD` | Section headers, secondary values, disabled items, time hints |
| Accent (`accent`) | `#FF8232` | 3 px focus rail, active `ON`/`NOW` pills, seekbar fill, skip pill border |
| Shadow (`shadow`) | `#08080A` | Single elevation shadow beneath panels and pills |

The configured `ui.accent_color` replaces the default accent. The selection surface stays fixed. Search accepts text keys, limits queries to 512 UTF-8 bytes and removes one code point per Backspace. File transitions close both overlays.

## Contrast Targets

- Primary text (`#F3F3F5`) over Panel (`#121214`) exceeds 16.5:1 contrast.
- Muted text (`#A3A3AD`) over Panel (`#121214`) exceeds 7.5:1 contrast.
- Accent Amber (`#FF8232`) over Panel (`#121214`) exceeds 7.4:1 contrast, and Panel text (`#121214`) on Accent pills exceeds 7.4:1.

## Typography

- **UI labels and dialogue search:** Inter (`v4.1`).
- **Telemetry HUD, timecodes, pills, and BPP metrics:** JetBrains Mono (`v2.304`) with tabular numerals.
- **Scale:** Menu items at 15 px, section headers and values at 13 px, telemetry HUD at 12 px, status pills at 11 px.

## Interface Rules

- **Transient overlays:** Nothing stays visible during normal viewing except skip pills (auto-dismissed after 6 seconds) or an explicitly toggled Render HUD.
- **Direct property binding:** Every menu row, toggle, and widget button maps to a real mpv property or `neon` plugin command.
- **Bounded text and redraws:** Long titles and subtitle lines truncate on UTF-8 boundaries or scroll via a bounded width cache (4096 entries); the marquee timer only redraws when the selected row overflows.
- **No Lua subprocesses:** Network requests, subtitle extraction, and clip export run on separate Rust worker threads. Lua renders `user-data/neon/*` state and dispatches user actions via `script-message`.
