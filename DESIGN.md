# Neon Visual Design Specification

Neon's on-screen interface is drawn directly through mpv's libass OSD overlay (`ui/neon_ui/`). The goal is a quiet cinema interface that stays invisible during playback and reads cleanly when summoned.

## Palette and Surface Hierarchy

All panels use dark translucent obsidian surfaces with crisp hairline borders so text remains legible over both dark letterbox bars and bright daylight scenes.

| Token | Hex (RGB) | ASS Alpha | Usage |
| :--- | :--- | :--- | :--- |
| Surface Base | `#0B0D12` | `18` (~90% opaque) | Primary menu panels, search modal, hub cards |
| Surface Elevated | `#141821` | `0E` (~94% opaque) | Active row highlight, pill chips, focused input |
| Border Hairline | `#262D3D` | `30` (~81% opaque) | 1 px panel stroke and section dividers |
| Text Primary | `#F3F5F8` | `00` (100% opaque) | Menu titles, active values, dialogue matches |
| Text Secondary | `#9BA4B5` | `00` (100% opaque) | Hints, timestamps, secondary metadata |
| Accent Cyan | `#4FD1C5` | `00` (100% opaque) | Focused cursor bar, active toggles, skip pill accent |
| Warning Amber | `#F6AD55` | `00` (100% opaque) | Thermal or battery governor step-down badge |

## Contrast Targets

- Primary text (`#F3F5F8`) over Surface Base (`#0B0D12`) exceeds 17:1 contrast.
- Secondary text (`#9BA4B5`) over Surface Base (`#0B0D12`) exceeds 7.5:1 contrast.
- Accent Cyan (`#4FD1C5`) over Surface Base (`#0B0D12`) exceeds 10.5:1 contrast.

## Typography

- **UI labels and dialogue search:** Inter (`v4.1`), clean geometric sans-serif with clear numeral legibility.
- **Telemetry HUD, timecodes, and BPP metrics:** JetBrains Mono (`v2.304`), tabular figures prevent horizontal jitter while playback counters tick.
- **Hierarchy:** Panel titles at 20 px, menu items at 16 px, hints and telemetry badges at 13 px.

## Restraint Rules

1. **Zero playback clutter:** Nothing stays on screen during normal viewing except transient skip pills (auto-dismissed after timeout) or an explicitly toggled Render HUD.
2. **Zero placebo controls:** Every menu row, toggle, and widget button maps directly to a real mpv property or `neon` plugin command.
3. **Bounded text and memory:** Long titles and subtitle lines truncate safely on UTF-8 boundaries or scroll smoothly via a bounded marquee cache so libass layout never spikes frame times.
4. **Zero shell-outs from Lua:** All network requests, subtitle extraction, and clip export run inside the Rust plugin background worker. The Lua layer renders state published under `user-data/neon/*` and forwards user actions via `script-message-to`.
