# Aurora Design Language

Aurora takes cues from three desktops and combines them into something of its own:

| Borrowed idea | Source of inspiration | Aurora's own take |
|---|---|---|
| A calm, content-first desktop with a top bar and an app shelf | macOS and GNOME | The bar is pinned edge-to-edge above windows, with the Aurora mark and app menus on the left, the clock centred, and Find and status controls on the right. The shelf still floats |
| Header bars: window tools live in the title bar | GNOME | Nav pills, title, view switch and search sit in one 46 px header; **monochrome controls on the right** (minimise, maximise, close) |
| Pills, filter chips, large radii, colour from wallpaper | Android / Material | Pill selection in the sidebar, **filter chips** in Find, and an **accent sampled from the wallpaper** at boot |
| Universal search | Spotlight / GNOME search | **Find** drops down from the bar, shows scope chips and a Private/Public/App badge on every result, and states its scope in the footer |

## Tokens (gfx/src/theme.rs)

- Accent: Aurora Teal `#2DD4BF` (default), replaced at boot by a saturation-weighted sample of the wallpaper.
- Supporting colours: violet `#8B5CF6`, amber `#F59E0B` (public), rose `#F43F5E` (errors), green `#34D399` (ok).
- Surfaces: light windows `#FBFCFD`, sidebar `#ECF0F5`, dark glass tint `#0E1322` with background blur.
- Radii: main bar square, windows 14, shelf 22, Find panel 22, pills fully rounded.
- Metrics: bar 32 px high with no screen-edge inset, header bar 46 px, shelf 64 px, rounded shelf tiles 44 px. Find, toasts, and window bounds start below the bar.
- Type: **Inter** for the interface (13 px body, 15 px titles, 10.5 px tracked section labels, 20 px search field) and **JetBrains Mono** for the terminal. Both are open-licensed (OFL); licences are in `assets/fonts/`.

## Rules

1. Everything is drawn by Aurora's own renderer: anti-aliased SDF shapes, soft shadows and frosted glass.
2. Aurora draws its own icons as vectors. Apps have softly rounded gradient tiles and distinct glyphs; folders have tabbed pockets and file types have folded sheets. Shape distinguishes the families without relying on color alone.
3. Apple, GNOME and Android assets (fonts, icons, wallpapers) are never shipped.
4. Privacy is visible: Find shows a lock with its search scope, Files shows "Private to <user>", and every result has a badge.

## Windows and pointer (0.3.0)

- Pointer: an original rounded dart in deep ink with a soft white rim and a teal spine; the hot spot is the tip. Only the cursor rectangle is redrawn when it moves.
- Windows: 14 px radius, a soft two-layer shadow, a focused window raised and its shelf dot lit. Drag by the header; controls use monochrome rounded backplates on the right (minimise, maximise, close), so they never compete with the accent colour.
- The window that has the keyboard is the one with colour: its title bar has the app's hue, a dark title and buttons on plates, and what is chosen in it has the accent. In the
  windows behind it the title bar is plain, title, sign and buttons are fainter (words still 4.5 to 1), what is chosen is a grey shade, and the Terminal's caret is only a frame. What a window is
  about keeps its colours: folders, tags, graphs, the text of the Terminal. High contrast makes nothing fainter and gives the window in front an edge of three points instead.
  (`Canvas::away` in `gfx/src/surface.rs`, test `front`, `aurora-preview front`.)
- Terminal: dark glass header with a pill showing `user@aurora`, mono text with colour roles (accent for folders and your private items, green for success, rose for errors, dim for hints).
- Notes: a path line, a sphere badge ("Private to alice", "Public", "System"), a hairline divider, then the text.
- Resizing (0.4.0): the left, right and bottom edges have 6 px grips and the bottom corners 16 px grips; the header stays reserved for dragging. Windows keep a 380 x 260 minimum and stay inside the screen. The pointer does not change shape yet.
- Hardware views (0.4.0): `devices`, `drives`, `usb`, `net` and `cpu` print aligned columns in the terminal: a bright heading, then two-space indented rows, with hints and the ACPI summary dimmed.

## 0.9 "Lumen" additions

Reference images supplied for this release (a knowledge-base app with 3D folder
cards, a dashboard greeting, a macOS-style login, a security toast and a Files
app in light and dark) were used as inspiration, not copied:

| Idea | Aurora's take |
|---|---|
| Sign-in over the wallpaper | Blurred wallpaper with a large clock and date, rounded account tiles with initials and an administrator shield, with a focus outline on the selected tile; the PIN and labelled power controls keep their existing positions |
| Folder cards and search results | `folder_rich`: a tabbed back plate and tinted front pocket. Files adds paper cues when it knows a folder's contents; Find uses the same family without inferring contents or permissions |
| Quick Access / Favorites | Files has a rail with a search pill (Ctrl Space keycap), places with counts or a lock, then a hero breadcrumb, folder cards in a grid (about 118 px wide, 128 px tall) and a file table with Name / Kind / Access / Size and access chips. Files and Find share the same file-type icons; those icons describe a suffix and are not a compatibility or playback guarantee |
| Corner notifications | 340 x 72 toasts under the bar on the right, 6 s, rose accent for warnings; 30 taller with one or two buttons, then 12 s. They stay while the pointer is on them. Two soft notes, once for several that come together |
| Light and dark | One `Pal` struct (ink, ink2, ink3, surface, surface2, rail, card, hairline, hover) with LIGHT and DARK values; Files, Notes and Settings draw from it |

QEMU captures: [diagnostic sign-in](screenshots/qemu-icons-signin.png),
[Files in light mode](screenshots/qemu-icons-files-light.png),
[Files in dark mode](screenshots/qemu-icons-files-dark.png), and
[Find](screenshots/qemu-icons-find.png). Build the diagnostic installer with
`TEST_SERIAL=1 bash scripts/build-media.sh`, then capture those screens with
`ONLY=icons RUN_BUILD=0 BOOT=media ./scripts/qemu-test.sh`.

Type stays Inter (17 px section heads, 76 px hero clock) and JetBrains Mono.

## 1.0 file system layer in Files
- DEVICES is built at run time from the disks the signed-in user may open:
  the AuraFS root first, then each disk under `/media`. The root keeps the
  solid drive icon; other disks use a drive with an eject mark.
- When several disks are listed, rows shrink from 32 to 24 px so the section
  fits the window; long labels end in "...".
- Inside a disk the breadcrumb starts at the disk's label, the footer shows
  that disk's free space, and the access badge reads "Public · FAT32 disk" or
  "Private to <user> · FAT32 disk", with the same colours as AuraFS spheres.

## 1.0 Player
- The Player is the one dark-only window: body rgb(0C,10,1A) in both
  appearances, so pictures are judged against black rather than a pale
  surface. The title bar keeps the window controls and shows a small
  rounded Player tile before the file name.
- The stage is black with 12 px corners and fills the window above the
  controls. Pictures keep their shape (letterboxed or pillarboxed) and are
  scaled smoothly; the stage corners clip them.
- Sound-only files show the sign for music, and a level meter below it: 32
  rounded bars, coloured from the accent to violet, each the loudness of
  1/30 s of the sound that has just played, so it moves with what is heard.
- With nothing open, or a file that cannot be played, the stage says so
  (`chrome::nothing`), and the buttons are faint.
- Controls: a thin seek bar (accent fill, white knob) with elapsed and total
  time under it, a 44 px accent play/pause circle in the centre with ten
  seconds back and on beside it, the format on the left (codec, size, rate,
  and how many pictures were skipped, if any) and the sound path below it, and
  a status chip on the right: "Playing", "Paused", then "Finished". Space or
  Enter toggles, Left and Right step, Esc closes.
- While playing, only the stage and, once a second, the controls are redrawn,
  so the rest of the desktop does not repaint.

## 1.0 display path
- The desktop looks the same whichever way it reaches the screen: drawn
  straight into the firmware framebuffer, or drawn into a RAM screen buffer
  that the user-mode `virtio-gpu` driver shows. Only changed rectangles are
  sent to the device, so the redraw rules above (damage only, the Player's
  stage only while playing) also keep the virtio traffic small.
- A user guide for the Player is in [PLAYER.md](PLAYER.md).

## Prism (0.11.0): colour system
- Accent palette of eight swatches (Coral, Amber, Lime, Teal, Sky, Indigo, Violet, Magenta) plus Auto, which follows the wallpaper.
- Wallpapers: Borealis (dark aurora), Bloom (light silk ribbons), Dusk (sunset ridges), or [a picture of your own](PICTURES.md#a-picture-as-the-wallpaper). Chosen in Settings > Appearance with light and dark modes, and kept for each person. Auto takes the default accent when a picture has no colours.
- Settings has the list of its pages at the side, as Files has its places: a coloured sign and a name each (`gfx/src/icons/page.rs`), in four groups. The signs are white on tiles made like those of the apps, darker on black. Below 760 points of width only the signs stay; 600x400 is the least size. A page is drawn as a window of its own beside the list (`Canvas::beside`), so that it counts from its own corner whatever is around it.
- Each app has its own hue, used for its dock icon and a soft tint at the top of its window.
- A page with nothing on it shows a sign of 40 points, paler than words, and why, in the upper third of the room (`chrome::nothing`; with a heading where something went wrong). What an app could not do is never put in the place of a document: `NotesState::document` is what can be printed or copied.
- A window in small is drawn by `chrome::miniature`: `Canvas::picture` takes the mean of the pixels that each new one stands for, with corners in proportion, an edge and a shadow, on a calm ground. The Task Manager and the switcher use it.
- Words have the room that the longest language and the largest letters need, or they are made to fit where they are drawn: `Fonts::fit` cuts names that a person gave, `Fonts::largest` makes the system's own words smaller until all of them show, `draw_in` does it for a button, `alike` for a row of them, and `apart` moves two lines that belong together apart. `gfx/tests/apart.rs` and `gfx/tests/wordy.rs` look at every scene and window for words over each other or cut off.
- Tabs are drawn with `Canvas::choice`, columns of numbers end below each other, and a state that is said in a word may have a light before it, never a light alone.
- Inspiration came from the eight images uploaded by the project owner (activity monitor, folder cards, dashboards, sign-in, toast, Files on silk ribbons). The Pinterest boards themselves were not provided, and nothing was copied.

## Native appearance consolidation (GPT development)

AppKit derives its default accent and surface palette from `gfx::theme`, rather than maintaining a second palette. Secondary text uses the stronger ink2 role. Accent button text chooses black or white from the accent's relative luminance. The existing appearance protocol and public Theme and Palette fields are unchanged.

The macOS-inspired integration retains Aurora's original assets, right-side window controls, global menus, Find, floating shelf, privacy labels and damage-based renderer. Future changes to chrome geometry must update painting, hit testing and damage regions together. Preserve high contrast and reduced motion; never require blur for legibility. Verify narrow screens, light/dark appearances, keyboard navigation and QEMU captures before declaring the visual integration complete.
