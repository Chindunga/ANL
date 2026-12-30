# Graphics pipeline

How a change on the desktop reaches the screen, and the plan for the graphics stack.

## Today

1. `desktopd` (ring 3) owns the desktop. Inside it, two parts:
   - The **window manager and apps** (`gfx/src/desktop.rs`) handle focus, placement, stacking, decorations and
     the built-in apps. Each window draws its body into its own canvas.
   - The **compositor** (`gfx/src/compositor.rs`) holds the surfaces (`under`: wallpaper, windows in
     stacking order, shelf and bar; `back`: `under` plus the Find panel, prompts, toasts and the pointer),
     the damage, and composition. The window manager hands it a scene for each composition: the wallpaper,
     then each window's body, mask and shadow, bottom to top, then a closure that draws the chrome on top.
2. The kernel sends input and timer steps as commands (`gfx/src/remote.rs`, `abi/deskipc.rs`) and asks for a
   frame (`Render`) when one reports a redraw.
3. The kernel copies the changed parts of `back` from `desktopd`'s memory into its own copy and presents them
   to the framebuffer (`kernel/src/udesk.rs`, `kernel/src/video.rs`).
4. With a RAM screen (virtio-gpu, the RV100 driver) a ring-3 display driver asks the kernel what changed and
   sends that to the device (`screen` call, `userland/src/bin/virtio-gpu.rs`).

Pointer moves and Player pictures already took a short path: the desktop redraws only the pixels involved and
reports one rectangle, which the kernel presents.

## The menus on the bar

`gfx/src/menubar.rs` lays out and draws the menus and the list of keys; `gfx/src/desktop/menus.rs` decides what is in
them and does what is chosen.

- **What is there** comes from the window in front, and is made when a menu opens. Edit is there for the Terminal, Files
  and Notes. A program's window has File and Edit of its own (below), so the bar leaves the desktop's out. An item
  that cannot be used now is faint and cannot be chosen.
- **Almost every item is something else too**: a key, a button or a click. Only copying a path or a whole document, and
  starting an empty text document, are done in the menus alone.
- **Names** come from `intl/src/menus.rs`, one row for each word in all five languages; a test keeps the rows full. The
  name of what is in front, a program's title included, is shortened so that the menus fit left of the clock.
- **Drawing:** an open menu lies over the finished desktop like the Wi-Fi menu, so opening, moving in and closing one
  composes nothing again. It goes when another window comes to the front, or a prompt asks something.
- **The log** has the English name of the menu and the item. A window is "(a window)"; its title is not logged there.
- **A program's own menus (ABI 1.35).** A program gives them for its window with `SURF_MENUS` (`gfx/src/progmenu.rs`), and says again when one of
  its items can be chosen or not. While the window is in front they stand in place of File, Edit, View and Go; Window and Help stay. The
  desktop draws them and has the keys while one is open; the program is told which item was chosen, in which of its menus, so that it can
  drop a choice made in menus that have changed since. The keys beside an item are the program's to act on. What a program calls its menus and
  items is not logged. At most 8 menus with 32 items each.

## Working with files in Files

New folder, rename, copy, move and delete are in the File and Edit menus, on keys (Ctrl+N, F2, Ctrl+C, Ctrl+X, Ctrl+V,
Delete) and, except for the first two, by dragging. `gfx/src/desktop/filework.rs` decides what is done, `gfx/src/filesheet.rs`
draws the sheet that asks for a name or whether to delete, and three `Provider` calls ask the kernel: `file_do` begins,
`file_work` says how far it is, `file_stop` ends it. The kernel does the work as the person, in the steps of
[ADR 0011](adr/0011-long-work-in-steps.md), so owners, access lists, labels and volumes count as they do for `dup`,
`move` and `drop`.

- **The places** in the sidebar and the Go menu: home and the folders in it for a person's own things (Documents, Downloads, Pictures, Projects), the trash, what is
  shared, and the disks. A new account has these folders (`seed::own_folders`); one that is missing in an older account is empty, not an error, and is made
  when somebody goes there or lets something go on it (`apps::own_place`). The rows come nearer to each other before a disk has no room.
- **Nothing is written over.** A copy beside its original, or where the name is taken, gets the next free name ("letter
  copy.txt", "letter copy 2.txt"). A move or a new name that is taken is refused and says so.
- **Folders are cards over the list of files, or rows in one list with them, or everything is a card.** Three buttons in the title bar change it, and
  the View menu. A press on the heading of a column sorts by name, date, kind or size, the largest and the newest first; a
  second press turns it round. Folders stay together before the files. Names go by what a person reads: "file 2" before "file 10",
  capital and small letters alike. In a list the headings stay in sight. When a window has no room, the date goes first, then the
  kind. Each person's choice is kept (`files` in `~/.aura-prefs`). `gfx/src/filelist.rs` has the orders and the columns.
- **Small pictures.** With everything as cards a picture shows itself, all of it in at most 100 x 78 points (`gfx/src/desktop/previews.rs`), any
  other file its icon, and under its name a file has what the folder is sorted by. Only the cards that show are read, one after the other, each by
  [a `mediad` of its own](KERNEL.md#the-media-decoder-process) with low priority, and one that is scrolled away or left behind is given up. What was read stays
  in memory while there is room (4 million pixels, 1000 files) and until the file changes, and goes when another person signs in. A file that is
  marked above public has its icon: nobody asked for it, and whoever is near would see it. The log says how many there are, not which.
- **A quick look** at what is chosen, with the space bar or from the File menu (`gfx/src/desktop/glance.rs`): a picture in its own shape,
  how a text begins (the first 16 KiB, a heading and a list in Markdown drawn as such, programs with letters of one width), or for
  everything else its icon, and always what it is, how large, from when and who can read it. The arrow keys go on in the folder and the
  look follows; Page Up, Page Down and the wheel move the text; Enter or Open opens the file; Space, Escape or a click beside it end the
  look. It is asked for with `Provider::glance`: the session decides whether the person may read the file, as for any other, and reads texts itself.
  A picture is decoded by [a `mediad` of its own](KERNEL.md#the-media-decoder-process), once the keyboard has rested on it for an eighth of a second, and what is no longer waited
  for is ended. Nothing is opened, no program gets a right by it, and the log has neither names nor contents. Locking the screen ends it.
- **The way to a folder** in the title bar always ends with the folder itself. If there is no room, the first ones give way to three dots,
  which lead to the last of them.
- **Dragging** onto a folder or a place at the side moves within a volume and copies to another one. The folder that would
  take it has an outline. Let go anywhere else, nothing happens.
- **Several at once.** Shift with an arrow, Home or End, or with a click, chooses all from where the choosing began; Ctrl
  with a click takes one more or one less; Ctrl+A takes all. The kernel says which of the two keys is held just before it
  hands over a press (`Event::With`). A press on one of several keeps them all, so that they can be dragged; let go
  without moving, that one alone is chosen. Rename, Open and Print need exactly one.
- **What others do shows by itself:** a file an app saves, one the Terminal removes, a disk that is plugged in. What is
  chosen stays chosen and the folder stays where it was scrolled to. It is read again when nothing is held or being
  drawn there, and only while it can be seen. A folder that is gone gives way to the one above it.
- **Delete puts things into the trash can**, the folder `~/Library/Trash`, which each account has for itself and which is
  made when the first thing goes there. Nothing is asked. Every item there remembers where it was (the tag
  `aurora.trashed`), and Put Back takes it there again, under another name if its own is taken by now. A folder that is
  gone is made again. The search and backups leave the trash can out.
- **For good, after a question:** Shift+Delete, Delete inside the trash can and on another disk (`/media`), and Empty
  Trash. Cancel is what Enter does there until Tab goes to Delete. What cannot go to the trash can (somebody else's file, one
  with a label above that of the trash can) is not deleted either; the question comes up with the reason.
- **One after the other.** Of several items, up to 16 quick ones are done between two pictures. Two copies in one go never
  get the same name, and one that fails does not keep the rest from being done: a notice names the first and how many more
  there are. It goes on behind the lock screen, whose notices name no files, but not for another person who signs in.
- **One thing at a time.** Work that takes long shows its progress at the bottom of Files, with Stop. The person can go on
  meanwhile. When it is done, Files chooses the new item, or a notice says it if the person is elsewhere. What was stopped
  or failed leaves nothing unfinished behind; of a folder that is moved or deleted, what was done already stays done.
- **The clipboard** holds a file's path here, not its contents, and not beyond the lock screen or for another account. A
  program cannot read it. Text that is copied takes its place, and the other way round.

## Dragging text and files

`gfx/src/desktop/dragged.rs` has what is held. A press that moves 8 pixels becomes a drag, and a label with the file's name or the start of
the text goes with the pointer, drawn like a menu over the windows, on every display it reaches.

- **Text out of a program (ABI 1.34).** The program gives it with `SURF_DRAG`, which is taken only while the button is held that was pressed in its
  content. The rest of that press is the desktop's. So no program can put text elsewhere without the person's hand on the button.
- **Over a program** the text sends `SURF_PTR_OVER` with the place, so that the program can show where it would go, and `SURF_PTR_AWAY` when it leaves.
  Let go, it sends `SURF_EV_DROP_TEXT` with a number, and only that program takes the text, once (`SURF_TAKE_TEXT`). What was not taken goes with the window.
- **On the Terminal** the first line goes to the command line without control characters, as with Ctrl+V. Nothing is run. Files put their paths there,
  in quotes if they have blanks.
- **Out of the Terminal:** a press on what is selected holds it. If the pointer does not move, that press ends the selection.
- **Given up** by Escape, by the lock screen and by a question on the screen. The log has the number of characters, never the text.

## Screenshots

`gfx/src/desktop/shoot.rs` takes them and `gfx/src/shot.rs` makes the PNG file.

- **What is taken:** Print (or Super+Shift+3) takes the display the pointer is on, Alt+Print (Super+Shift+5) the window in front, and
  Shift+Print (Super+Shift+4) an area, chosen by dragging or with the arrow keys. The View menu has all three. The pointer is
  never on them. A window's picture has only the window, also where another covers it, and its round corners are clear.
- **Where it goes:** `~/Pictures/Screenshot <date> <time>.png`. A notice says so. Files opens it in [Pictures](PICTURES.md).
- **No program can take one**, and none is told of one. There is no call for it: the picture goes from the desktop to the
  kernel, which writes it as the person (`aush/src/pictures.rs`).
- **Labels:** the file gets the highest [level](SECURITY-BASELINE.md#labels-and-clearances) of what the person has read since
  signing in, as that may be on the screen. It is refused if that is above their clearance.
- **Never of the lock screen,** nor while a permission or administrator question is up. What was asked for before the screen
  was locked, and not drawn by then, is dropped, and all of it is when another person signs in.
- **It does not hold the desktop up:** the file is made and written in pieces of at most 40 KiB, one between two pictures. At most four wait.
- **The log** has the kind and the size of a picture, never what is on it.

## Several desktops

`gfx/src/desktop/desks.rs` has four desktops, which share the displays. Each window is on one of them.

- **Going there:** Super+Ctrl with Left or Right, Super+1 to Super+4, the Window menu, or the boxes on the bar, which are there
  as soon as a second desktop is in use. With Shift, Super+Ctrl+Left or Right takes the window in front along. There is no going
  around at the ends, and nothing happens while the mouse button is held.
- **A window elsewhere** is treated as a minimised one: it is not drawn and gets no keys, and its program goes on. It
  remembers whether it was minimised on its own desktop.
- **Whatever brings a window to the front goes to its desktop:** the shelf, the Window menu (which says where each window
  is), the Task Manager, Find, a file opened in it. A new window comes up on the desktop that shows. Alt+Tab stays on it.
- **Its name** shows for a moment in the middle of the screen, and the screen reader says it.
- **All displays change together.** The desktops are the session's: they are as they were when the person comes back.

## The shelf

- **What is on it:** the apps that the person keeps there, then the others that are open, in the order in which they were opened, and Public folder at the end. At first
  Files, Terminal, Find, Settings and Notes are kept. A dot marks what is open.
- **A click** starts what is not open, brings what is open to the front, and with an app in front goes on to its next window. Its windows on other desktops
  and minimised ones come up too.
- **A right click** (or Shift+F10 on the keyboard) opens the item's menu: its windows by their titles, Open or New Window, Keep on the Shelf, Move Left and
  Move Right, and Close Window or Close All Windows. What is kept, and its order, is a choice of each person's (`shelf` in `~/.aura-prefs`; up to 20 apps).
- **Dragging an icon** takes it to another place among what is kept. Off the shelf it is not kept there any more (`Remove from the Shelf` under the icon
  says so before it is let go), and an open app that is dragged among them is kept from then on. Escape leaves all as it was. The public folder stays where it is.
  A click counts when the button comes up, over the icon on which it went down.
- **Files let go on an icon** are opened with it, up to eight at once: texts with Notes (one) and the Text Editor, pictures with Pictures, sound and films with the Player,
  packages with Software, and other kinds with the app that [says it opens them](APP-PACKAGES.md#kinds-of-file). The Terminal gets their paths, the public folder
  a copy of them, or the files themselves where Files would move them. What takes them lights up. Dropping gives an app no right to read: it is asked for as with any other file.
- **Something held over the icon of what is open** for 0.7 s brings its window to the front, so that it can be let go there.
- **While an app starts** the light under its icon grows and fades until its first window comes, 12 seconds at most. With Reduce Motion, or without animations,
  it is half as bright as that of an open one and still. `gfx/src/desktop/shelfdrag.rs` has all of this.
- **Its name** shows above the icon that the pointer or the keyboard is on.
- **When it gets full** the icons shrink, down to two fifths. Whatever does not fit then is reached with Alt+Tab, the Window menu and the Task Manager.
- Programs that belong to no package (developer programs started in the Terminal) have an icon for each window, with the general sign, and cannot be kept.
- An app's name and icon come from its signed manifest ([the icon](APP-PACKAGES.md#the-icon)). The shell reads them, `gfx/src/icons/sign.rs` draws them.
- Host tests `gfx/tests/shelf.rs`; `aurora-preview shelf` draws the pictures; QEMU suite `display` (`shelf_work`).

## Windows that open again

Whoever wants it finds their windows again when they sign in after a restart (`wins reopen on`, Settings > Appearance; off until
then). `gfx/src/desktop/again.rs` does it.

- **What is kept:** for each window its place and size, what it fills of the display, its desktop, whether it is minimised, and what
  it shows: the folder in Files, the text in Notes, the page of Settings, and the file a program named with `SURF_DOCUMENT` (ABI
  1.42). The order in the file is the order on the screen, from below.
- **Where:** `~/.aura-windows`, private like the rest of the home folder. It is written two seconds after a change, when the screen is
  locked and before the machine goes off, and only if something is different. Turned off, the file is deleted.
- **When they come back:** at the first sign-in on a desktop, in place of the two windows a new one has. Not after a lock, not for
  whoever somebody becomes in the Terminal, and not when `desktopd` failed: what is kept stays then, but one of the windows may
  have been the reason.
- **Programs** are started again if they are apps (from a package, started by the person): by name, with their file, without a file
  that is gone. The next one starts when the window of the last is there, or after ten seconds. A window goes to its old place at
  once and to its old size when the program has said which sizes it may have.
- **The keyboard stays where the person uses it.** A window that comes back goes under those that were over it, and under every
  window the person has opened or used since.
- **Fewer or smaller displays:** each window is moved so that its title bar is in reach.
- **Not the Player**, which would begin to play, and not programs that are no apps: their name says too little to start them again.
- **The log** has how many windows were kept and came back, and the names of apps, never what was open in them.

Tests: `gfx/tests/again.rs` on the host; in QEMU the `apps` suite turns the machine off and on and compares what is kept.

## The size of everything

On a screen with small pixels, windows, text and controls drawn pixel for pixel would be too small to read and to hit. So the
desktop is laid out in *points*, and each point is drawn with 1, 1.25, 1.5, 1.75, 2, 2.5 or 3 pixels a side (`gfx/src/scale.rs`).
Nothing is enlarged afterwards: letters, round corners, shadows and lines are drawn with the pixels there are.

- **By itself**, from what the screen says about itself (below): as large as the true size of its pixels asks for, with 135 points to
  the inch on screens up to 18 inches, which are laptops and nearer to the eyes, and 110 on larger ones; the nearest size of those
  above is taken. A screen that does not say how large it is, or that is larger than 40 inches (a television or a projector, seen from
  who knows where), gets 100% up to 1599 pixels on its shorter side, 150% up to 1999, 200% up to 2879 and 300% beyond. It is never so
  much that less than 1024x640 points would be left.
- **By choice**: Settings > Appearance, `display scale 100|125|150|175|200|250|300`, or `display scale auto`. It is kept for each
  person with the other choices of the look; the sign-in screen has the size of who was last here, and after a start what suits the
  screen. `display scale` alone says how it is.
- **Where points and pixels meet**: `Canvas` alone knows pixels. All outside of it, layout, damage and the pointer's place, counts in
  points; what the kernel hears and says (pointer, damage, outputs, the Player's picture) is in pixels, converted in
  `gfx/src/remote.rs`. A damaged rectangle covers every pixel it touches; at sizes in between, one more on each side.
- **A second screen** has the primary one's scale.
- **Programs' windows** are laid out in points as before. A program that asks for it (`SURF_SCALE`, ABI 1.45) draws with the small
  pixels itself, and its picture goes to the screen as it is; every app made with the SDK does so without knowing. The picture of one
  that does not ask is enlarged with smooth edges. The desktop has a sixth of its memory for such pictures, and an app uses a
  quarter of its own at most: where that is not enough, a window has fewer pixels, and is enlarged from those.

`gfx/tests/look.rs` compares a desktop with twice the pixels with the ordinary one, `gfx/tests/damage.rs` runs its random sessions at
every scale and changes the scale while they run, and the `display` QEMU suite starts on a screen of 2560x1600. To look at a scene at
another size: `SCALE=150 aurora-preview look`.

## What a screen says about itself

Every monitor and laptop panel carries a block of 128 bytes, its EDID, that tells its maker and name, how large its picture is, the
pixels it is made for and how often it shows them. The kernel keeps one for each output (`kernel/src/monitor.rs`) and gets it from

- the firmware, which has read it to set the screen up (`EFI_EDID_ACTIVE_PROTOCOL`, else `EFI_EDID_DISCOVERED_PROTOCOL`), before the
  kernel leaves it;
- the display driver, for each output and again when something is plugged in: it hands the bytes on and does not look at them
  (`screen` op 11, eight at a time). The virtio-gpu driver asks its device (`GET_EDID`);
- the registers of the simple display adapter that QEMU and Bochs have.

`gfx/src/edid.rs` reads the block. It comes from outside, so its sum has to be right, and what cannot be is not believed: projectors
and televisions like to give the shape of their picture (16 by 9, 160 by 90 mm) as its size, or none, and the "monitor" of a virtual
machine is a window whose size nobody knows. The desktop is told the size in millimetres when it starts and when it changes
(deskipc 30), and draws everything at the scale that suits it unless a person chose one. The pace of frames follows the refresh rate if
the screen runs in the mode it is made for: a frame for every picture it shows up to 120 a second, for every second or third one of
faster screens. `display` and Settings > About say what the screen is; the log has its size and rate, but not its name, and its serial
number is not even read. Tested in `gfx/src/edid.rs` (every single wrong bit, and blocks full of noise), by the `acpi` fuzz target, and
in the QEMU suite `screens`: a 13 inch panel through the adapter's registers and an 8 inch one through the driver, made with
`scripts/qemu-patches/0007-edid-monitor.patch` (`SCREEN=… scripts/run.sh`), and a third one through a firmware that tells it: the
one that QEMU starts does not, so `tools/edid-shim` stands in for it. No real monitor has been tried.

## Selecting in the Terminal

`gfx/src/desktop/select.rs` turns presses and keys into a selection, and `TermState` in `gfx/src/apps.rs` keeps it.

- **By pointer:** dragging selects characters, a second press in the same place a word, a third the line. A word ends at
  a blank, a quote, a bracket, a comma or a semicolon, so a path or an address is one word. Going on from the second or
  third press takes whole words or lines. Dragging above or below the window scrolls.
- **By keyboard:** Shift with Up and Down takes whole lines; Escape lets go.
- **What is copied** (Ctrl+Shift+C, or the Edit menu): a line that was wrapped on the screen is one line, and blanks at
  its end stay out. The command line cannot be selected. More than the clipboard holds (16 KiB) is refused with a
  notice, not cut. Ctrl+C keeps ending programs.
- **Places count lines from the first there ever was**, so output that comes in, and old lines that go at the top, leave
  the selection on its text.
- **The log** has how many characters were selected or copied, never which.
- **Right-to-left lines** are selected in the order their characters are written, which is not the order they are seen in.
- **Double presses** need the time of each press. The desktop's own clock stands still between ticks, so `desktopd` and
  the kernel's fallback desktop set `input_ms` before each event.

## Damage (stage 1)

`gfx/src/damage.rs` keeps what changed as at most 16 rectangles, clipped to the screen, or the whole screen.
It never reports less than was added. A rectangle that does not fit merges the pair whose union adds the
least area. Once the rectangles cover 70% of the screen, the whole screen is presented, since one copy is
cheaper than many.

Rules in the desktop:

- **The default is the whole screen.** Every change that marks the desktop for recomposition without
  saying where (`dirty_all`) damages the whole screen. A full redraw from an entry point (`handle`, `tick`)
  that recorded no damage of its own also damages the whole screen (`settle`). So does a render with nothing
  recorded. A change that forgets to record its damage is still drawn in full, never lost.
- **A frame that looks like the last one shows nothing.** A program may draw its window again as it was: a clock whose
  tenths are the same, a list that was read again. The desktop compares the window, finds no difference, and if nothing else
  asked for the frame either it reports no rectangles: nothing is drawn, copied or sent to the display
  (`Compositor::is_still`). Test images draw such a frame all the same and compare it with the one before. The program still
  hears that its picture was presented.
- **Confined changes say where.** The clock damages only the bar. Process output and a new prompt damage only
  Terminal's window. Typing and editing in Terminal, moving the selection in Files and scrolling Notes damage
  only that window (`mark_content`). The pointer's old and new spots join any partial damage.
- **Some states are always drawn whole:** the sign-in screen, a change of the magnifier's level and a theme change.

The render outcome carries the rectangles to the kernel (deskipc version 2). The kernel copies only those
rows from `desktopd` and presents only them (`Framebuffer::present_rects`). It copies the whole picture when
its copy is new: the first frame, a new size, or a `desktopd` started after a failure. It also copies the
whole picture when the outcome holds more than 16 rectangles. One that holds none leaves the picture as it is.

For display drivers, the kernel keeps both interfaces:

- `screen` op 1 (the first interface): one rectangle around everything that changed. The RV100 driver
  still uses it.
- `screen` op 3: the same areas as separate rectangles, one per call, 0 when none are left. virtio-gpu uses
  it, so a frame that changed a corner and the clock sends two small updates instead of one large one.
- `screen` op 4 and op 5: display hot plug. The driver reports a monitor connected to or disconnected from
  an output, and reads devd's answer about what a new monitor shows (see DRIVERS.md, virtio-gpu).

Reset semantics are unchanged: after a wake from sleep, either op first reports a reset, and the driver sets
up the device and redraws everything.

**What a frame costs:**

- **Rows, four pixels at a time.** Most of a frame is window pixels copied over others, shadows, and the blur under the shelf
  and the bar. `gfx/src/rows.rs` does these by the row: `cover` (a window with its mask), `darken` (a shadow), `tinted` (glass)
  and `blur`. With SSE2 (`desktopd`) four pixels are in a register; the kernel, which has none, runs the same steps in plain
  Rust. The loops are written out because the userland is built for size, where the compiler makes no such loops by itself.
  Each gives exactly what the plain way for one pixel gives (`blend_u8`, a sum divided by its count), and tests compare all of it.
- **Only what was composed is copied.** `back` is `under` with the pointer and whatever else is over the desktop. A frame copies
  the parts composed for it and those that something was drawn over in the last one, not the whole screen (`Compositor::refresh`);
  each frame says where these are, or that they may be anywhere (`Compositor::drawn_over`: while a menu, a panel, a toast or the
  like is there). Test images compare the rest with `under` in each such frame (trace `compose: N pixels of the screen differ from a
  full composition where nothing is over it`).
- **A window on its way** (opening, closing, to and from the shelf) is drawn over the finished desktop, of which nothing is
  composed again meanwhile (`Run::over` in `gfx/src/desktop/motion.rs`). A window that reaches under the bar or the shelf
  moves in the desktop layer, below them.
- **The shelf with its glass** is left alone when nothing within the reach of its blur was composed.
- Measured on the build machine with the settings of the image, at 1280x800 and at 3840x2160 (before, after): a whole frame 5.6
  and 2.9 ms, 29 and 19 ms; a step of dragging a window 5.6 and 2.8 ms, 19 and 6 ms; a key in the Terminal 1.7 and 0.6 ms, 8 and 2.4 ms.
  A step of a window that opens (770x486, at 1280x800) took 16 ms and takes 6.

**How damage is checked:**

- Test images turn on the compositor's checks (`Desktop::set_verify`) in `desktopd`. Before each render with partial damage, the desktop keeps
  the previous picture. Afterwards it counts pixels that changed outside the reported rectangles. Any such
  pixel is logged (`damage: N pixels changed outside ...`) and the frame falls back to the whole screen.
  Every QEMU suite fails on such a line, and on one that says a composition limited to the damage differs from a full one.
  The main test also fails if no frame presented less than the whole screen.
- The host test `gfx/tests/damage.rs` does the same with random but repeatable keys, clicks, drags, notes and program
  windows (`DAMAGE_RUNS=200` for a long look).
- What is drawn from something other than a window's own state is compared with what was drawn last, not marked by each
  place that changes it: the marks on the shelf, the outline of the keyboard, the place of a toast. Glass (the Find
  panel, a toast) is presented whole when anything under it is.
  These checks, and the full composition compared with every 4th clipped one, are held off while the Player
  plays a clip (`compose: frame checks held off while a clip plays`, logged once). They cost a full
  composition and two copies of the screen, which made the clip's pictures up to 130 ms late in test images
  and failed the presentation-delay check; the 50 ms limit is unchanged.
- `cargo run -p aurora-preview -- damage` drives the real desktop on the host: process output, the clock,
  pointer moves, typing, the Find panel, a window drag, a theme change and the lock screen. After each step
  it presents only the reported damage into a simulated screen and compares it with the desktop's picture,
  failing on any difference.

## The surface contract (roadmap 11.1, ABI 1.21)

The rules are in one pure module, `gfx/src/surfspec.rs`, which the kernel uses and the host tests check.
- **Identity.** A surface id, unique while the surface lives, and a *generation*. The generation starts at 1
  and goes up on every resize (`SURF_RESIZE`) and with every scale (`SURF_SCALE`). A submission names its generation, and one for another
  generation is refused with `Again`, so a picture drawn at the old size never lands in the new buffer.
- **Dimensions, stride and format.**
  - Size: 1 to 1024 points a side, with a pixel for each, or up to 3 a side once the program has asked for a scale (ABI 1.45). Format: `SURF_FMT_XRGB8888`, the only one so far.
  - The desktop's copy is packed, 4 bytes for each pixel of a row.
  - The program's buffer has its own stride: at least that, a multiple of 4, at most 16384.
  - `SURF_DESCRIBE` reports all of these, plus the latest submitted and the latest presented sequence
    numbers.
- **Buffer ownership.** Acquire, submit, release:
  - The program owns its buffer, except during `SURF_SUBMIT`.
  - During the call the kernel copies the rows of the changed rectangles from that buffer into the desktop's
    copy, process to process. The program is blocked meanwhile, so it cannot tear the picture.
  - When the call returns the buffer is released, and the program may draw again.
  - The desktop owns its copy. Nothing is mapped into both, so the lifetime of every byte is plain.
- **Damage.** At most 16 rectangles, clipped to the surface; none means all of it. The copy, the window's
  redraw and the screen damage are exactly these rectangles. Damage is bounded everywhere: 16 rectangles per
  submission, and 16 per frame in the compositor (`damage.rs`).
- **Sequence and presentation timing.** Each accepted submission gets the next number, returned by the
  call. After each frame is presented, every program whose submissions are now on the screen gets
  `SURF_EV_PRESENTED`, with the latest number and the time. A program can pace itself to the display (frame
  pacing follows the screen, see stage 6) instead of drawing frames nobody sees. A full mailbox loses only a notice: the
  next frame reports the latest number again.
- **Resize.** The desktop gives the surface a new, cleared buffer and the window keeps its place at the new
  size. The old and new extents are damaged; nothing else is.
- **Sizes the person chooses (ABI 1.31).** A program says between which sizes its window may be (`SURF_LIMITS`). Until it does, the
  window stays as it is.
  - Dragging an edge or a corner, or filling the desktop, changes the window's frame at once and sends the program
    `SURF_EV_SIZE`. It answers with `SURF_RESIZE` and a picture. Only one size is asked for at a time: the next
    goes out when the last is answered, so a slow program is never behind by more than one.
  - A new buffer begins with the old picture at the top left, so there is no blank window while the program draws.
  - A program that does not answer within a second gets its window back at the size it has.
  - `SURF_RETITLE` changes the title, and `SURF_DOCUMENT` (ABI 1.42) says which file shows ([Windows that open again](#windows-that-open-again)).

`SURF_COMMIT` (ABI 1.15) is the special case: current generation, packed stride. Tests:
- host: `surfspec` (sizes, generations, stride and format refusals, clipping, row spans inside both buffers);
- host: `gfx/tests/sizes.rs` (dragging, limits, one size at a time, no answer, filling the desktop, titles);
- preview: `aurora-preview damage` resizes a surface with the damage check on;
- QEMU: `display` runs `surfdemo`'s 13 contract checks. These cover description, stale generation, bad
  strides, a padded buffer, waiting for its presented notice, and resize and back, which are then seen in
  the window manager's trace.

## GPU composition (stage 1, 2026-12-23)

On a virtio-gpu with 3D (VIRTIO_GPU_F_VIRGL: QEMU's `virtio-gpu-gl-pci`, rendered by the host's OpenGL), the
display driver composes the screen on the GPU (`userland/src/bin/virtio-gpu.rs`):

- It creates a virgl context of its own (context 1) and a texture only the GPU holds (resource 2, the size of the
  screen buffer). The scanouts show resource 2, mirrored and extended outputs included.
- The screen buffer stays resource 1. For each change the kernel reports, the driver sends that area to resource 1
  (as before), then has the GPU copy it into resource 2 (virgl `RESOURCE_COPY_REGION`) and flushes resource 2.
- A self-test runs first: two layers (64x64 and 32x32, the second over part of the first) are composed on the
  GPU, read back (`TRANSFER_FROM_HOST_3D`) and compared pixel for pixel. virgl reports no errors for its
  commands, so this is the check. Without 3D, or if the test fails, the scanouts show resource 1 directly, as
  before, with a warning.
- Our textures are kept row 0 at the top (`FLAG_Y_0_TOP`, as QEMU makes 2D resources). The GPU stores them
  upside down, so copy coordinates count rows from the bottom; `copy_region` converts.
- After a driver restart or a wake from sleep the device has been reset: context, textures and the self-test are
  made again.

Tested by `ONLY=gpu-compose` (QEMU with `virtio-gpu-gl-pci` and `-display egl-headless`; in CI too). The test
checks the self-test line, two scanouts showing the composed screen, that typing changes the composed screen
(screendumps of a GL scanout are what egl-headless read back from the GPU), that updates are composed by the
GPU, and the driver restart and sleep. QEMU is built with virglrenderer and OpenGL (`scripts/build-qemu.sh`),
plus small patches (`scripts/qemu-patches/`), two of them for this: headless GL without a GPU (Mesa's surfaceless platform, for
containers and CI runners) and screendumps of a GL scanout.

**Blending on the GPU (stage 2, 2026-12-23).** virglrenderer 1.0 reads a blit's alpha-blend flag but never acts on
it, so translucent layers are drawn: a pass-through vertex shader and a fragment shader that samples the layer
(TGSI text), blend state for premultiplied "over" (`ONE`, `ONE_MINUS_SRC_ALPHA`), no depth, stencil or culling,
a nearest sampler, and a four-vertex strip written into a vertex buffer with `RESOURCE_INLINE_WRITE`
(`blend_layer`). Its self-test blends a 32x32 B8G8R8A8 layer (alpha rising left to right, green rising top to
bottom, so a flip either way shows) over a copy of the base, reads it back and compares every pixel with the same
blend in software, within 2 per channel. Positions and texture rows are both counted from the bottom, like the
copy path. Without it the GPU still composes opaque layers, with a warning. Two things learned: virgl refuses
`FLAG_Y_0_TOP` on a buffer, and QEMU answers OK for a resource virgl refused, after which the whole context
ignores its commands. So every GPU step is checked by reading back.

So far the GPU composes one opaque layer, the screen buffer desktopd composed on the CPU, and the blend path is
proven but not yet fed.

**Windows on a GPU layer (stage 3, 2026-12-23; sizes and opacity 2026-12-30).** While a window is dragged, opens, closes, goes to
the shelf or comes from there, it is on a layer of its own, and the GPU blends that layer over the screen, each time at another
place, and smaller and fainter where that is asked for. A step then composes, copies and sends nothing of what lies under
the window.

`abi/gpulayer.rs` says what a layer is; `desktopd`, the kernel and the driver all use it. A `Layer` is a picture (premultiplied
B8G8R8A8, at most `room` pixels) with up to two parts. A `Part` is a rectangle of the picture with its place and size on the
screen (never larger than in the picture) and its opacity. The first is the window with its shadow, the second the pointer, which
is below the window in the picture. The pieces:

- **desktopd** (`Desktop::update_lift`, `gfx/src/desktop.rs`) lifts the dragged window when the kernel says
  layers are composed (`GpuLayers`, deskipc version 8, with parts since 35). It also needs these to hold:
  - the window is on top;
  - nothing is drawn over it: no panel, prompt, toast, caption or focus outline;
  - there is one output and the magnifier is off;
  - its visible extent stays clear of the bar and of the shelf's glass, which the chrome draws over windows.
    That extent is the body plus every shadow pixel above 4 of 255; fainter shadow changes nothing by more
    than 4 levels.

  The desktop layer is composed without the window and the pointer. A move changes only where the parts are: the frame reports
  no rectangles (`Compositor::layer_moved`). Only new content in the window paints the picture again (`Desktop::floating`).
  When any condition stops holding, or the button is let go, the window goes back into the desktop layer at its new place.
- **A window that opens, closes or goes to the shelf** (`How::Float` in `gfx/src/desktop/motion.rs`) does it on a layer
  under the same conditions, except that it may pass over the shelf. What comes over it on the way (a menu, a notification, the
  lock screen) ends the movement. As the processor has nothing to draw, windows move in this way on slow computers, too; without
  layers they do only on those that are fast enough (`Pace`).
- **The kernel** (`video::layer`) keeps the layer in a buffer with `room` for a window as large as the screen: a header page
  (a generation, then `Layer::words`), then the pixels. It checks what desktopd says (`Layer::pixels`), copies the pixels only
  when they change, and after each frame it damages the old and the new places of the parts for the driver. The
  generation is odd while the kernel writes, so the driver reads a consistent layer.
- **The driver** maps the buffer (`screen` op 10), makes it the memory of a texture, and says it composes layers
  (op 7). The kernel offers layers only while that driver is the one showing the screen. For each changed
  rectangle the driver copies the screen buffer into the composed screen, then blends what the parts have there
  over that (`compose_layer`), with a linear sampler where a part is smaller than in the picture. The blend self-test samples its
  layer from inside a larger texture, once as it is and once at half its size and strength.

Checks:
- **Host** (`aurora-preview damage`): with layers on, a dragged Files window is lifted, and five moves damage
  nothing. The desktop with the layer blended over it in software (`Layer::show`) is compared with the frame composed with
  the window in it, within 3 per channel. Result: 0 pixels off.
- **Host** (`gfx/tests/motion.rs`): two desktops do the same, one of them with layers. Every step of a window that opens, goes down,
  comes up and closes looks the same on both (within 6 per channel, but for up to 300 pixels), the pointer goes over it all the while,
  the picture is made once, and no pixel of the desktop is presented between the first step and the last.
- **QEMU** (`gpu-compose`): the Terminal is dragged in 8 steps, and the screen is read back from the GPU with the
  button still held. It must match the screen after the button is let go, when the window is composed on the CPU
  (0.00% of pixels differed). The layer must come down having moved at least 4 times, and almost nothing of the
  desktop may be copied meanwhile (0 KiB in the run). Then Files opens, goes to the shelf, comes back and closes, each time on a
  layer whose picture is sent once.

**Stage 4 (2026-12-24): what is left to gain, measured.** The host damage run and the test images name every
frame that damages the whole screen, and where it came from. With the stage 3 layer in place, the remaining
whole-screen frames on the desktop were not composition work the GPU could take: they were redraws nobody
needed. These now damage only what changes:
- pressing a window's title bar or edge to start a drag or resize: nothing, unless the press raised the window
  (it used to recompose the whole screen before every drag);
- minimising: where the window was, the window that gets the focus, the bar and the shelf;
- opening a window: its place, the window that loses the focus, the bar and the shelf;
- another window coming to the front: both windows, whose title bars look different there (`Desktop::settle_front`);
- a minimised window's content changing: nothing until it shows (a body of a new size on screen still damages
  the whole screen, since what resized it may not have said where the window was);
- opening, closing or choosing in Find: see Damage tracking above.

Overlay panels (the notification centre, the Wi-Fi menu) were considered for a layer of their own and left
out: a change in a panel only presents its rectangle again, without composing anything under it, so a layer
would copy the same pixels. Whole-screen frames remain for the lock screen, theme and effect changes, and
sign-in, where everything does change.

**One wait for each frame, and a GPU that stops answering (stage 5, 2026-12-29).** The driver used to send every changed
rectangle by itself: upload, copy, blend and flush, each with a wait of its own, more than three for one frame. Now
it collects the areas of a frame (up to 12), uploads them without waiting, has the GPU copy and blend all of them with one
submission, and flushes once, with the rectangle around them. While it waits it looks for half a millisecond, then sleeps until
the device's interrupt.

| The same desktop run (`gpu-compose`, 1280x800, llvmpipe behind QEMU) | before | now |
| --- | --- | --- |
| a frame, on average | 31.4 ms | 20.2 ms |
| the longest one | 64.3 ms | 38.1 ms |
| waits for the GPU, for about 125 frames | 403 | 125 |

What is left is mostly QEMU's: at each flush it reads the whole GL screen back.

A device that does not answer within 5 s used to end the driver, and the screen stood still until it was started again; one that
never answered would have ended every new one too. Now the driver resets the device and sets it up once more, and after a second
silence it goes on *without* the 3D side: the kernel is told that nobody composes layers any more, so a window that is
being dragged returns to the desktop layer. After the reset no memory is the device's any more, so nothing it still had in hand
is written over. `kselftest gpu-stall` (test images) makes the device miss a command; `gpu-compose` runs it and then compares the
screen.

Next:

1. **Every window on its own layer**, composed by the GPU in stacking order. That needs window bodies as
   textures and the chrome (bar, shelf glass, overlays) as layers of their own.
2. A native GPU (the Haswell bring-up in [NATIVE-GPU.md](NATIVE-GPU.md)) would need the same layer interface
   with its own planes or blitter.

## Plan

1. **Damage tracking**: done as described above. Precise damage also comes from window moves (old plus
   new rectangle), toasts (their area when they appear or go, and again when a change under their glass
   touches them) and typing in the Find panel (the panel's area). Opening and closing Find damage the panel, the
   bar, the shelf and the focused window (2026-12-24; it was the whole screen).
2. **Explicit surfaces**: window bodies become retained surfaces with their own damage. The software
   renderer stays the reference. *Started 2026-12-16:* window bodies were already retained canvases redrawn
   only when marked. Composition of the desktop layer (`compose_under`) is now limited to the bounds of
   the damage: `Canvas::set_clip` bounds every drawing operation, and a clipped operation gives the same
   pixels inside the clip as an unclipped one (host test in `canvas.rs`). The shelf blurs what lies under
   it, so a clip that touches it grows to cover it. The clip is skipped when it would cover 3/4 of the
   screen or more. Test images compare every 4th clipped composition with a full one and log any
   difference; the main QEMU run fails on one. Per-window damage inside a body: a content-only change
   (`mark_content`: Terminal output and prompt, Task Manager samples and previews, Files selection, Settings
   and Software navigation) no longer damages the whole window. Before the frame, the body is drawn again
   and compared row by row with its previous pixels, and only the bounds of what differs are damaged. A
   redraw that changes nothing composes and presents nothing. The test images' damage check (every changed
   pixel must lie in a reported region) covers it, and the main QEMU run requires one such change.
3. **Compositor and window manager split inside `desktopd`**: done 2026-12-16. The compositor
   (`compositor.rs`) owns composition, clipping, damage and layer order. Its damage API says what a change
   needs:
   - `recompose(r)` / `recompose_all()`: the desktop layer changed there, or everywhere.
   - `recompose_later()`: a window body changed. Where is found by comparing the body's pixels before the frame.
   - `present(r)`: only an overlay changed there.
   - `also(r)`: extra area for the same frame, such as the pointer.

   The window manager (`desktop.rs`) keeps focus, placement, stacking policy, decorations and the apps. It no
   longer touches the surfaces' pixels, except in the Player fast path, which copies a picture into them.
   Composition now redraws each damaged rectangle separately instead of their bounding box. Overlapping
   rectangles merge, and one that reaches the shelf's glass grows to the whole band. A frame with the clock
   and a change in Terminal composes two small areas, not most of the screen (preview: 2 rectangles, 4% of
   the screen). Host tests: separate clips give the same pixels as a full pass, and the clip rules hold.
   Test images still compare every 4th clipped composition with a full one. `aurora-preview damage`
   (part of `scripts/release-gate.sh`) fails on a damage miss, a composition difference or a bad frame. It
   found the Find panel's typing damage 12 px short of its shadow (blur 40 reaches 60 px), now fixed.
4. **Presentation boundary**: done 2026-12-16. Each step copies only what changed. Each step is counted,
   and `display` shows the counts:
   ```
   presentation: N frame(s), M of them the whole screen (F as the kernel's copy was new, Z magnified)
   copied: A KiB from desktopd, B KiB to the screen, C KiB to the device (the whole screen every frame: W KiB)
   pictures: P KiB copied once, from the decoder straight to desktopd
   ```
   - **desktopd → kernel**: only the reported rectangles (whole screen only for a new copy: first frame,
     new size, or a restarted `desktopd`).
   - **kernel → screen**: the same rectangles. With the magnifier: where they can be seen in the enlarged picture, and the
     whole screen only when it shows another part (`Part::seen` in `gfx/src/enlarge.rs`).
   - **screen → device**: a RAM screen's driver is told the same rectangles (`screen` op 3).
   - **Player pictures**: they used to go from `mediad`'s slot into a kernel buffer and then into
     `desktopd`, two full copies through ring 0 per picture. Now `proc::transfer` copies them once,
     page by page, from one process's memory straight into the other's, with no kernel buffer. `mediad`
     gets the slot back (`frame_taken`) only after that copy.
   - `peek`, `poke` and `transfer` copy at most 64 KiB per hold of the scheduler lock. A whole-screen copy
     (4 MB at 1280x800) used to hold it, with interrupts off, from start to end.

   QEMU checks: after the Player clips (boot 9), pictures were copied straight to desktopd and less than the
   whole screen was copied every frame. With virtio-gpu (boot 10), the device was sent something, but less
   than the whole screen every frame.
5. **Application surfaces**: done 2026-12-16 (ABI 1.15, `CALL_SURFACE`). Ordinary programs can open windows.
   - **Create**: a program asks for a surface of `w` x `h` pixels (at most 1024 a side; 4 per program, 16 in
     all). `desktopd` opens a window and keeps a pixel buffer of that size, at a fixed address.
   - **Commit**: the program draws into its own buffer and commits it with the rectangles that changed (at
     most 16, clipped to the surface; none means all). The kernel copies just those rows straight from the
     program's memory into `desktopd`'s buffer (`proc::transfer`), then tells `desktopd`. The window is drawn
     again and only what changed is damaged.
   - **Release**: when the call returns, the desktop has the pixels and the buffer is released; the program
     may draw again. The program is blocked in the call while its buffer is read, so a commit never shows a
     half-drawn picture.
   - **Validation**: the kernel checks the size, title, counts, rectangles, that the buffer is readable
     (`Fault`), that the surface belongs to the caller (`NoEnt`), and that the caller is the person at the
     screen (`Perm`). The desktop running in the kernel takes no program windows (`NoSys`).
   - **Input**: keys and clicks in the focused window, and the person closing it, arrive as `SURF_MSG`
     messages from pid 0. A surface goes when it is destroyed, when its window is closed, when its program
     ends, and when `desktopd` is replaced (also on a switch to another person's session).
   - **Tests**: QEMU `display` (`app_surfaces`). `surfdemo` checks the refusals, then: its pixels are shown;
     a key reaches it and its 32x32 commit changes only that square on the screen; a click arrives in window
     coordinates; the window goes when closed by the person, destroyed by the program, or when the program is
     ended. `aurora-preview damage` opens, commits, types into and closes a surface with the damage check on.

   Not yet: shared buffers (the commit is one copy, as with a Wayland SHM buffer); windows surviving a session
   switch; text input methods. Resizing came with the surface contract (below).

   Also found in this stage: the test image built the SSE `desktopd` without the `test-units` feature, so
   its damage and composition checks never ran in QEMU. Only the host preview tested them. `build-media.sh`
   now passes the same features to that build. Test images also name where each whole-screen frame came from
   (`damage: whole screen from desktop.rs:N`, by `#[track_caller]`). That trace led to precise damage for
   focus changes, opening and closing Find, closing windows and app state changes (`mark`). In boot 9,
   whole-screen frames fell from 60 of 161 to 40 of 152.
6. **Advanced output**: extended displays, frame pacing, animation scheduling, optional GPU
   acceleration, and effects that can each be turned off. Done in part:
   - **Effects that can each be turned off**: `theme effects shadows|blur|animations|windows|all on|off` in the
     shell. Off, an effect costs nothing: no window shadow maps or soft shadows (`Canvas::no_shadows`), glass
     drawn as a plain tint with no blur passes (`Canvas::flat`: the shelf, the Find panel, toasts, the
     sign-in backdrop), no animation frames. The desktop's status line shows effects that are off
     (`fx=shadows:off,...`); a change redraws everything once.
   - **Animation scheduling**: every outcome tells the kernel when the desktop next needs a `Tick`
     (`Outcome::wake`, deskipc 4; `Desktop::next_wake`): the next frame of an animation, a toast going, the idle
     lock, a Task Manager sample, a sign-in to run. The kernel used to tick `desktopd` every 20 ms; it now
     ticks it only when that time comes, when the session's pending prompts change (`Console::ui_ask`), or
     once a second as a safety net. The first animation is the toast: it slides in over 200 ms and out before
     it goes, a frame every 16 ms, damaging only its own area. Its clock starts at the tick after it was
     shown, so a desktop that slept for seconds does not skip the slide.
   - **Windows that move** (`gfx/src/desktop/motion.rs`): a window that opens or closes grows and fades a little
     (160 and 120 ms), one that goes to the shelf or comes up travels between its place and its icon (200 ms).
     Meanwhile it is a layer of an AGX scene (docs/AGX.md): one image of the window with its shadow, made once
     and again when its content changes, drawn between the other windows and the shelf, so the shelf's glass
     blurs it like any window. What the desktop knows of the window is already as it will be: keys and presses
     go to it at once. There is one movement at a time, it goes by the clock (a slow frame shortens the way,
     not the wait), and each frame damages only the old and the new place. Nothing moves with Reduce Motion or
     animations off, on the sign-in screen, with extended outputs or the magnifier, for a window behind another
     one, or for one whose picture is over 12 MiB. By itself it happens only where frames are quick: the desktop
     measures how long it takes to put a million pixels together, and windows move at 8 ms or less.
     `theme effects windows on|off` decides that for good; `all on` goes back to measuring. While `powerd` has the machine save
     power nothing moves either, unless it was turned on by hand.
     On the build machine a step of a 760 by 486 window takes up to 7 ms, most of it the composition of the desktop itself.
   - **Icons that glide** (`desktop/shelfslide.rs`), likewise: when an app opens or goes, or an icon is dragged, the others make
     room or close up in 180 ms, the new one grows, the one that goes shrinks, and one that is let go goes from the hand to its
     place. Presses and the screen reader go by the places everything is on its way to. Another person's shelf is there at once.
   - **Panels that fade** (`desktop/fade.rs`), on the same computers and with the same switch: menus, the panels of the bar, Find, the
     sheets, the notes in the middle of the screen, another desktop, and light and dark. What is new is there at once
     and takes keys and presses; for 70 to 180 ms its part of the screen still shows some of what was there in the frame
     before, less and less. Each frame is compared with the one before it, so no panel needs to know of it. Questions that
     give rights never fade and end whatever does, nothing fades when another person's screen comes or the screen
     is locked, and the pictures from before take 12 MiB at most (larger ones change at once). Host tests `gfx/tests/motion.rs`.
   - **Panels that come to their place** (`Desktop::coming`, `Over::above`), a part of the same: the panels of the bar begin 12 points higher,
     behind the bar, Find, the list of keys, the print sheet and questions of Files 16 points higher, the quick look as much
     lower, and settle within 240 ms without going past. Clicks count at the place they are on their way to. A panel is drawn as always
     and knows nothing of it: `Canvas::lift` moves what is beneath out of the way, and `land` moves it back together with the panel, so that glass
     and shadow lie on what is really there.
   - **Switches that slide** (`gfx/src/knobs.rs`): the knob of a switch in Settings goes to the other side within 200 ms, a little longer than
     high on its way, and the colour comes with it. Each window's canvas remembers the switches that were drawn on it and what each said; when one says something else
     the next time, it begins where it was. So it slides whoever turned it, also with a command in the Terminal, and turned back on its way it goes back from
     there. The switches of another page, app or person are there at once. The window is drawn again for each step and only the pixels that differ are presented: the switch.
     It is for the same computers as windows that move, and the screen reader says the new state at once.
   - **Frame pacing** (`video::pace`): the desktop's frames are presented at most once per refresh: 60 a second, or what the monitor
     says ("What a screen says about itself"). A frame asked for sooner waits for the next one, and the changes made meanwhile go out with it (the
     compositor keeps adding to the damage until it renders). The pointer and video pictures are not held
     back. `display` reports frames, requests that waited, frames that waited longer than two refreshes, and
     the slowest frame, plus how many ticks `desktopd` got and how many were not needed.
   - **Tests**: `aurora-preview damage` slides a toast in and out (13 and 14 frames, each checked against a
     full composition), checks the wake times, and turns each effect off and on again. `gfx/tests/motion.rs`
     moves windows from the left and from the right: each frame's changes are in its damage, and at the end the
     screen is the one of a desktop whose windows do not move. `gfx/tests/damage.rs` does it among everything else;
     `aurora-preview motion` draws the steps. QEMU `display`
     (`advanced_output`) turns effects off and on from Terminal, moves a window all four ways, checks the status line, the pacing period,
     and that most 20 ms slots needed no tick.

   **Extended displays** (done). A monitor plugged into a second output extends the desktop to the right of
   the primary output: windows and the pointer cross the edge, while the menu bar, the Dock, notifications
   and centred sheets stay on the primary output. The picture follows the same path as before:
   `desktopd` draws into its back canvas (`Desktop::back`), the kernel pulls the damaged rows into its own
   copy (`kernel/src/udesk.rs`, `pull`) and writes them to the RAM screen buffer, and the driver copies the
   damage to resource 1.
   1. The kernel allocates the screen buffer, before boot services end, with a row stride of twice the
      firmware's width, so a second output of up to the same size fits to the right. `fb.w` stays the
      primary width; only the copy and the driver use the stride (`screen` op 6 reports it).
   2. When a monitor is connected, devd answers `extend` (the default) or `mirror`. The kernel extends one
      output at a time, at the monitor's size within the room in the buffer (`width <= stride - w`,
      `height <= h`), and records it (`video::EXT`). It mirrors a further output, or one with no room. The
      driver backs resource 1 with the whole stride, shows `(0, 0, w, h)` on scanout 0 and `(w, 0, w2, h2)`
      on the extended output, and copies damage up to the stride. After a wake it sets the extended output
      up again.
   3. The kernel tells the desktop (`Screen::set_extended`; deskipc `Extend`). `desktopd`'s compositor and
      wallpaper grow to the total width (the wallpaper is drawn again at the second output's size beside
      the primary's). The desktop keeps two sizes: the primary output (`w`, `h`) for the bar, the Dock and
      sheets, and the whole desktop (`total_w`) that bounds the pointer, window moves and resizes. The
      kernel's pointer is bounded the same way. While the screen is locked, the sign-in screen is on the
      primary output and the extended one is dark, so no window shows there.
   4. When the extended monitor is pulled, the output is turned off, the desktop shrinks back, and windows
      that were on the extended output come back onto the primary one, as does the pointer. A desktopd
      that is restarted, or a session switched to, is told about the extended output.
   5. Tests: `aurora-preview extend` (in the release gate) extends a 1280x800 desktop by 1024x768, checks
      the picture's width, the wallpaper there, the pointer's right edge, a Terminal dragged across, the dark
      extended output while locked, every frame against a full composition, and that taking the output away
      brings the Terminal and the pointer back. The `monitors` suite signs in, connects a 1024x768 monitor, checks devd's `extend`, the
      kernel, driver and desktop lines and that output 1 is lit, drags the Terminal 1100 px right across
      the edge and checks that output 1 shows it (the area it moved onto changed), then pulls the monitor
      and checks the desktop is 1280x800 again. It repeats at 800x600 and ends with a 160x120 monitor left
      dark. Every other suite keeps the 1280x800 primary output. Monitors present at boot are still
      mirrored by the driver's start-up (`boot10`).

   Toward more than one extended output (2026-12-23, step 1 of the plan below): the compositor's `Fold` now
   holds up to three `Part`s, each with its desktop rectangle and its canvas column, and folds windows, the
   pointer sprite and damage for all of them (host test `two_extended_outputs_fold_side_by_side`;
   `clamp_to_parts` keeps the pointer on an output). The desktop, the kernel's scan-out and devd still drive
   one extended output. Step 2 (done): the desktop keeps a list of up to three outputs (`Desktop::set_outputs`,
   `desktop::Out`), each on a side of the primary or of an earlier one; `place_outputs` works out where each
   stands and refuses a layout in which one would overlap another or stand beside a later one, and nothing
   changes then. Windows on an output that moves go with it; the pointer and windows stay on the outputs
   (the gaps of an L-shaped desktop included). deskipc `Outputs` (tag 29) carries the list; the preview's
   `extend` scenario checks three outputs and both refusals. Step 3 (done): the kernel keeps
   a list of up to three extended outputs (`video::EXTS`), each with its own column of the screen buffer
   (now four primary widths wide); devd's answer to the driver carries the column (screen op 5, bits 8-31),
   and the virtio-gpu driver scans the output out from it. A role may name another output
   (`extend-right-1`, from `display 2 right of 1`); where the place asked for is taken, the output stands on
   the same side of another extended output, and beside the primary when the one it names does not extend
   the desktop. When an output leaves, those beside it take its place and are shown again from their new
   columns; one that no longer fits mirrors. Windows go with their output (`desktop::Out.id`). Step 4 (done):
   the `monitors` suite runs with three outputs: output 2 extends right of the primary, moves right of
   output 1, takes the Terminal dragged across from output 1, takes output 1's place when it is unplugged
   (the Terminal going with it), and keeps it when output 1 comes back. Not done: per-output scale.
   Since 2026-12-25 an output can stand part-way along the edge it touches: `display 2 right by 200` (200 pixels
   down; negative is up), `display 2 above of 1 by -100` (100 pixels left). At least 64 pixels of the two edges
   stay together, so the pointer can cross. devd keeps it as a role such as `extend-p200` or `extend-above-1-m100`.
   Tested in `aurora-preview extend` and the `monitors` suite.

   6. Step 3: monitors connected at start-up are offered to devd as well (the kernel holds them until devd
      runs), so they extend the desktop by default instead of staying mirrored. `display <output>
      extend|mirror|dark` switches an output's role while it runs; devd keeps the choice for that output.
      Tested in `monitors` (switching both ways, the kept choice, a restart with the monitor connected).

   7. Step 4: the extended output can stand left of the primary one (`display <output> left`; `right` and
      `extend` put it back). Desktop x then runs from `-w2` to `w`. The screen buffer, the kernel's copy and
      the driver keep the extended output right of the primary in memory; only the compositor folds: desktop
      x below 0 lies `w + w2` further right in the canvas (`compositor::Fold`). A window across the edge is
      drawn in both parts, each clipped to its output, and its damage becomes the whole width. The pointer
      sprite is drawn the same way, and a Player window on the left output is composed whole. Bar, Dock and
      sheets stay on the primary output, at canvas x 0. Changing sides keeps windows on the extended output
      there (their x moves by the width of both outputs), and the kernel's pointer range follows
      (`video::pointer_x_range`). devd now keeps the choices in `/etc/aura/displays` (the kernel's file
      service lets devd, and only it, use that file; devd path-limits itself to it), so they survive a
      restart. Tested in `aurora-preview extend` (the left placement, a window across the edge, every frame
      checked against a full composition, switching sides) and in `monitors` (`display 1 left`, a Terminal
      dragged across the left edge, and a restart that restores the left placement from the file).

   8. Step 5: above and below as well (`display <output> above|below`). The fold is now general
      (`compositor::Fold`): the extended output's desktop rectangle starts at an origin that follows from the
      side (`compositor::Side`), and its part of the canvas lies `(w - ex, -ey)` away; a window or the pointer
      sprite across an edge is drawn in each output's part, clipped to it, and damage is the box around both
      parts. The pointer is kept on the outputs, moving to the nearest one where they do not touch
      (`compositor::clamp_to_outputs`, which the kernel's pointer uses too), so it no longer reaches the
      dead corner beside a smaller extended output. Windows may go up onto an output above (their top may
      reach `-h2`); the menu bar takes clicks only on the primary output. Changing sides keeps windows on the
      extended output at the same place on it. Tested in `aurora-preview extend` (above and below: the
      pointer's limits, a window across the top edge drawn in both parts, moving with the output to below)
      and in `monitors` (`display 1 above`, the Terminal moving with the output and dragged across the top
      edge, and the restart restoring the placement above).

   Not yet: per-output scale; frames follow the primary output's refresh rate alone. **GPU acceleration**: see "GPU
   composition" below.
