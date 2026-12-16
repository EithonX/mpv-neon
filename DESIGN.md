# Neon Visual Design Specification

Neon's on-screen interface is drawn directly through mpv's libass OSD overlay (`ui/neon_ui/`). The goal is a quiet cinema interface that stays invisible during playback and reads cleanly when summoned.

## Palette and Surface Hierarchy

All panels use dark charcoal surfaces paired with a warm amber focus accent (`#FF8232`) and hairline borders so text remains legible over both dark letterbox bars and bright daylight scenes. These tokens match `ui/neon_ui/renderer.lua` and `neon.toml`.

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
| Shadow (`shadow`) | `#08080A` | Restrained single elevation shadow beneath panels and pills |

## Contrast Targets

- Primary text (`#F3F3F5`) over Panel (`#121214`) exceeds 16.5:1 contrast.
- Muted text (`#A3A3AD`) over Panel (`#121214`) exceeds 7.5:1 contrast.
- Accent Amber (`#FF8232`) over Panel (`#121214`) exceeds 7.4:1 contrast, and Panel text (`#121214`) on Accent pills exceeds 7.4:1.

## Typography

- **UI labels and dialogue search:** Inter (`v4.1`), clean geometric sans-serif with clear numeral legibility.
- **Telemetry HUD, timecodes, pills, and BPP metrics:** JetBrains Mono (`v2.304`), tabular figures prevent horizontal jitter while playback counters tick.
- **Hierarchy:** Menu items at 15 px, section headers and values at 13 px, telemetry HUD at 12 px, status pills at 11 px.

## Restraint Rules

1. **Zero playback clutter:** Nothing stays on screen during normal viewing except transient skip pills (auto-dismissed after 6 seconds) or an explicitly toggled Render HUD.
2. **Zero placebo controls:** Every menu row, toggle, and widget button maps directly to a real mpv property or `neon` plugin command.
3. **Bounded text and memory:** Long titles and subtitle lines truncate safely on UTF-8 boundaries or scroll smoothly via a bounded width cache (4096 entries), and the marquee timer only redraws when the selected row actually overflows.
4. **Zero shell-outs from Lua:** All network requests, subtitle extraction, and clip export run inside the Rust plugin background worker. The Lua layer renders state published under `user-data/neon/*` and forwards user actions via `script-message`.
