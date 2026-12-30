# design.md

The **mid** design system and UX standards — single source of truth for the desktop UI.

## Principles (HCI)
- **Visible system status:** every download shows live progress, speed, and state.
- **Minimal cognitive load:** one primary flow — paste URL → detect → download.
- **Consistency:** one typeface, one palette, reusable components, predictable actions.
- **Feedback:** detection result and per-download status are always explicit (queued,
  downloading %, done, failed) — never a silent spinner with no end.
- **Recoverability:** failures are shown with the reason; resume is implicit on retry.

## Brand
- Name: **mid** (lowercase). Tone: fast, honest, technical, unfussy.
- Icon: Sankofa, the Adinkra symbol of the Akan people (Ghana), "go back and fetch it", as mid
  does when it resumes; gold `#f2b544` on deep earth `#1c1410`. Master `src-tauri/app-icon.svg`;
  `npx tauri icon src-tauri/app-icon.svg` regenerates the app icons, and with
  `-o extension/icons -p 16,32,48,128` the extension's. Chosen 2026-12-20 over arrow marks and
  three other heritage marks (Maasai collar, Zanzibar door, kanga).

## Design tokens
Defined in `tailwind.config.js` (`theme.extend`):
| Token | Value | Use |
|-------|-------|-----|
| `mid.bg` | `#0b0c0e` | app background (deepest) |
| `mid.surface` | `#131519` | sidebar, panels |
| `mid.elevated` | `#1a1d23` | cards, inputs, hovered rows |
| `mid.border` | `#242933` | hairline borders, progress track |
| `mid.text` | `#e7e9ec` | primary text |
| `mid.muted` | `#868d99` | secondary text |
| `mid.faint` | `#5b616c` | tertiary / disabled |
| `mid.accent` | `#ffb547` (Macheo) | emphasis, progress fill, active icon |
| `mid.accent2` | `#ff7a45` (Macheo) | gradient partner for primary button/progress |
| `mid.success` | `#4ade80` | completed |
| `mid.warn` | `#fde047` (Macheo) | warnings |
| `mid.danger` | `#ef4444` (Macheo) | errors / failed |

Plus `shadow-premium` (inset top highlight + soft drop) and a faint radial accent glow on the
body (top-left). Gradients use `from-accent to-accent2`.

**Accent palettes (switchable, Options › Colour).** Accent, warn and danger are CSS variables
(`ui/src/styles.css`, `ACCENTS` in `ui/src/main.js`), saved per webview in `localStorage`
(`mid.accent`). Chosen 2026-12-20 to replace teal, which read calm and clinical; the brief was a
colour of expectation, for when something you want is on its way.

| Palette | accent → accent2 | warn | danger |
|---|---|---|---|
| **Macheo** (sunrise, default) | `#ffb547` → `#ff7a45` | `#fde047` | `#ef4444` |
| Jacaranda (violet bloom) | `#c8a8ff` → `#9d7bff` | `#fbbf24` | `#f87171` |
| Waridi (rose) | `#ff8fc7` → `#ff5fa2` | `#fbbf24` | `#ef4444` |
| Cyan (mid's first colour, the owner's) | `#5eead4` → `#2dd4bf` | `#fbbf24` | `#f87171` |

Each palette moves warn/danger as needed so neither looks like the accent. The extension is
fixed to Macheo (it cannot see the app's choice).

- **Typography:** DM Mono (weights 400/500), self-hosted via `@fontsource/dm-mono`
  (offline-capable). Monospace throughout — it is the brand voice.
- **Icons:** Lucide (`data-lucide` + `createIcons`). Used: download-cloud, download,
  search, inbox, file-down. Keep stroke width default; size via Tailwind `w-*/h-*`.
- **Theme:** dark-first (`color-scheme: dark`).

## Information architecture
Two-pane layout, learning from IDM's app IA (category tree + toolbar + downloads grid) but
modernized into a premium dark aesthetic — not IDM's dated Win32 look.

**Left sidebar (232px):**
1. **Brand** — gradient mark + "mid / download manager".
2. **New download** — primary gradient button (focuses the URL field).
3. **LIBRARY** nav — All downloads, Downloading, Completed (with live counts).
4. **CATEGORIES** nav — Video, Music, Documents, Programs, Compressed, Images (counts).
5. **Footer** — "no telemetry" + version (opens What's new; says "update" when there is one).

**Main pane:**
1. **Add-URL bar** (sticky, blurred) — URL input with link icon, Detect, Download.
2. **Detection card** — collapsible; filename, type+kind, size, resumability.
3. **View header** — current category title + item count, and "Saving to <folder> Change".
   A row's second line is its folder (the URL is in the tooltip); a finished row has Open + folder
   buttons where the bar was. Long paths lose their middle, never their end (`shortDir`).
4. **Downloads table** — fixed columns `Name | Size | Status | Speed | Progress`
   (`grid-cols-[1fr_96px_120px_110px_200px]`), newest first; empty-state when none.

Selecting a sidebar item filters the table (client-side) by derived category or status.

## Components
- **Input:** elevated bg, leading icon, border → `accent/70` + `accent/30` ring on focus.
- **Button (primary):** `from-accent to-accent2` gradient, `brightness-110` on hover,
  `shadow-premium`; dark text for contrast.
- **Button (secondary):** elevated bg + border, border→`accent/60` on hover (Detect).
- **Nav item:** icon + label + count; active = elevated bg + accent icon.
- **Detection card:** header (filename + downloadable badge) over a key/value grid.
- **Download row:** category icon + name + faint URL; right-aligned size/speed; status
  chip (color by state); gradient progress fill with % (indeterminate shimmer when the
  total is unknown).

## Row categorization
Rows are filed into categories by file extension (and `media stream` kind → Video),
mirroring IDM's category tree. Unknown types live only under "All downloads".

## States
- Download: `queued` → `N% (x/y)` → `done` (accent) | `failed` (danger, reason in title).
- Empty list: inbox icon + "No downloads yet."
- Non-desktop (browser preview): actions report "runs in the mid desktop app."

## Responsive behavior
Min window 640×480. The list scrolls; the action row stays fixed. Long URLs truncate with
a full-value tooltip.

## Accessibility
- Contrast: text/bg and accent/bg meet WCAG AA for body text.
- Keyboard: Enter in the URL field triggers Detect; all actions are buttons (focusable).
- Icons are decorative; status is always conveyed as text, not color alone.

## Evolution
New views (settings, queue, media-stream picker) must reuse these tokens and components.
Document any new component here before shipping it.
