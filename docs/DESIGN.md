# Design System

Freefall borrows its visual world from the **night stratosphere above a softly lit cloud deck**: deep slate-indigo sky, layered translucent clouds, diffused moonlight edges, and crisp high-altitude typography. It is meant to feel calm, weightless, and unobtrusive sitting over your daily desktop—never neon, loud, or cluttered.

## Logo

| File | Usage |
|---|---|
| [`../assets/logo-mark.svg`](../assets/logo-mark.svg) | App icon, About panel, installer artwork, 32 px and up |
| [`../assets/logo-mark-mono.svg`](../assets/logo-mark-mono.svg) | System tray icon, favicon, monochrome contexts (`currentColor`) |
| [`../assets/banner.svg`](../assets/banner.svg) | README header and release previews (`1200×360`) |

The mark pairs a rounded downward glide chevron (representing effortless descent onto the screen) with a hollow interior wing cutout and quiet horizontal cloud ribbons. Keep clear padding of at least 20% around the icon and avoid harsh drop shadows or bright outer glows.

## Typography

| Role | Family | Weight / Tracking | Notes |
|---|---|---|---|
| **Wordmark** | `Instrument Sans` | `600–700`, `-0.035em`, lowercase `freefall` | Paired with the squircle mark; prose uses title case `Freefall` |
| **UI & Live Pill** | `Instrument Sans` (fallback: `Segoe UI`, `system-ui`) | `400–600`, `-0.01em` | Legible at `12–13 px` in overlays and calm in dense Dev panes |
| **Telemetry & JSON** | `JetBrains Mono` (fallback: `ui-monospace`) | `400–500` | Strictly for coordinates, latencies, raw JSON, and logs |

Avoid all-caps eyebrow labels, middle-dot meta chains, and decorative monospaced UI headings.

## Color Palette

### Core Sky & Cloud Tokens

| Token | Hex | Role |
|---|---|---|
| `Stratosphere` | `#0B1220` | Deepest canvas background (Dev mode base, banner zenith) |
| `Twilight` | `#121C2E` | Docked panes, sidebars, secondary surfaces |
| `Cloud Deck` | `#1C2A40` | Raised cards and the Live Pill glass tint |
| `Cirrus Mist` | `#DCE7F4` | Primary text and crisp icon strokes (~13:1 contrast on `#0B1220`) |
| `Haze` | `#8DA2BE` | Secondary descriptions and muted timestamps (~6.3:1 on `#0B1220`) |
| `Horizon` | `#7CC4FA` | Primary accent: listening indicator, annotation rings, active focus |

### State Tokens

| Token | Hex | State |
|---|---|---|
| `Clear` | `#6ED3B4` | Healthy / settled / task complete |
| `Sunbreak` | `#F2C478` | Confirm-gate waiting / paused / attention |
| `Storm` | `#E87D7B` | Error / abort / destructive action warning |

### Hairlines & Glass

- Panel border: `1px solid rgba(220, 231, 244, 0.12)`
- Active annotation ring: `1.8px solid rgba(124, 196, 250, 0.85)` with soft dashed outer frame (`rgba(124, 196, 250, 0.32)`)
- Glass Live Pill: the window itself is the glass. Windows draws the acrylic blur, the native rounded corners and the shadow; CSS adds a light `Cloud Deck` tint (`rgba(28, 42, 64, 0.34)` → `rgba(11, 18, 32, 0.5)`) and a 1px horizon line along the top edge in the current state colour (`Horizon` listening/acting, `Sunbreak` confirm/paused, `Storm` error).
- Radius hierarchy: OS window corners (Live Pill), `14–16 px` (windows, panels), `8–10 px` (inputs, buttons, code chips)

## Motion

Motion responds strictly to state changes or user input: soft fade-in/out on screen annotations (~180 ms), gentle breathing dot only while actively listening, and immediate cut to `Sunbreak` amber when paused by physical override. Respect `prefers-reduced-motion`.
