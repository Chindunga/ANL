# Aurora Design Language

Aurora takes cues from three desktops and combines them into something of its own:

| Borrowed idea | Source of inspiration | Aurora's own take |
|---|---|---|
| A calm, content-first desktop with a top bar and an app shelf | macOS | The bar **floats** with rounded corners and an inset; the app name and menus sit beside the Aurora mark; the clock is **centred** |
| Header bars: window tools live in the title bar | GNOME | Nav pills, title, view switch and search sit in one 46 px header; **monochrome controls on the right** (minimise, maximise, close) |
| Pills, filter chips, large radii, colour from wallpaper | Android / Material | Pill selection in the sidebar, **filter chips** in Find, and an **accent sampled from the wallpaper** at boot |
| Universal search | Spotlight / GNOME search | **Find** drops down from the bar, shows scope chips and a Private/Public/App badge on every result, and states its scope in the footer |

## Tokens (gfx/src/theme.rs)

- Accent: Aurora Teal `#2DD4BF` (default), replaced at boot by a saturation-weighted sample of the wallpaper.
- Supporting colours: violet `#8B5CF6`, amber `#F59E0B` (public), rose `#F43F5E` (errors), green `#34D399` (ok).
- Surfaces: light windows `#FBFCFD`, sidebar `#ECF0F5`, dark glass tint `#0E1322` with background blur.
- Radii: bar 12, windows 14, shelf 22, Find panel 22, pills fully rounded.
- Metrics: bar 32 px with an 8 px inset, header bar 46 px, shelf 64 px, shelf icons 44 px **circles**.
- Type: **Inter** for the interface (13 px body, 15 px titles, 10.5 px tracked section labels, 20 px search field) and **JetBrains Mono** for the terminal. Both are open-licensed (OFL); licences are in `assets/fonts/`.

## Rules

1. Everything is drawn by Aurora's own renderer: anti-aliased SDF shapes, soft shadows and frosted glass.
2. Icons are original: circular, gradient-filled, with simple white glyphs.
3. Apple, GNOME and Android assets (fonts, icons, wallpapers) are never shipped.
4. Privacy is visible: Find shows a lock with its search scope, Files shows "Private to <user>", and every result has a badge.

## Windows and pointer (0.3.0)

- Pointer: an original rounded dart in deep ink with a soft white rim and a teal spine; the hot spot is the tip. Only the cursor rectangle is redrawn when it moves.
- Windows: 14 px radius, a soft two-layer shadow, a focused window raised and its shelf dot lit. Drag by the header; controls are monochrome circles on the right (minimise, maximise, close), so they never compete with the accent colour.
- Terminal: dark glass header with a pill showing `user@aurora`, mono text with colour roles (accent for folders and your private items, green for success, rose for errors, dim for hints).
- Notes: a path line, a sphere badge ("Private to alice", "Public", "System"), a hairline divider, then the text.
- Resizing (0.4.0): the left, right and bottom edges have 6 px grips and the bottom corners 16 px grips; the header stays reserved for dragging. Windows keep a 380 x 260 minimum and stay inside the screen. The pointer does not change shape yet.
- Hardware views (0.4.0): `devices`, `drives`, `usb`, `net` and `cpu` print aligned columns in the terminal: a bright heading, then two-space indented rows, with hints and the ACPI summary dimmed.
