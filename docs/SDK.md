# The AuroraOS application SDK (1.0)

Roadmap 11.2. This guide covers writing a graphical app for AuroraOS. It uses only documented interfaces, all of them listed in
[SYSCALLS.md](SYSCALLS.md). Nothing in the SDK reaches into the desktop's internals.

The SDK is two crates:

| Crate | Where | What |
|---|---|---|
| `appkit` | `appkit/` | The parts that do not touch the system: the [lifecycle](#lifecycle), [input events](#input), the [standard controls](#controls), the [file dialog](#files) and the [appearance](#appearance). Plain `no_std` Rust, tested on the build machine (`cargo test -p appkit`). |
| `aurora-sdk` | `userland/sdk/` | The system side. Its runner opens the window and drives `appkit` with what the kernel reports. It also reaches the clipboard, notifications, sound, files and the network. |

## A first app

`aurora-dev new <folder> <name> [title]` begins an app in a folder of its own ([Making and distributing an app](DEVELOPERS.md#2-write-the-app)).
It starts with `userland/sdk/template/app.rs`, a complete app: the one below, in [three languages](#languages). That is built with every image, so it always compiles.

```rust
struct Starter;
impl App for Starter {
    fn title(&self) -> &str { "Starter" }
    fn size(&self) -> (u32, u32) { (300, 120) }
    fn build(&mut self, ui: &mut Ui) {
        let mut col = Column::new(12, 12, 276, 8);
        ui.text_field(NAME, col.next(28), "Your name");
        ui.button(GREET, col.next(28), "Greet");
        ui.label(OUT, col.next(20), "");
        ui.focus(Some(NAME));
    }
    fn action(&mut self, cx: &mut Cx, a: Action) {
        if a == Action::Pressed(GREET) || a == Action::Submitted(NAME) {
            let t = format!("Hello, {}", cx.ui.text(NAME));
            cx.ui.set_text(OUT, &t);
        }
    }
}
aurora_sdk::app_heap!();   // memory that grows on demand
fn main() -> i32 { aurora_sdk::run(&mut Starter) }
```

An app implements `aurora_sdk::App`, and `aurora_sdk::run` does the rest. Only three methods are required:
- `title` and `size` describe the window.
- `build` adds the controls.

Every other method has a default that does nothing:
- `size_limits` (1.4) lets the person resize the window, between a least and a most size; `resized` then lays the controls out again.
- `action` receives what the person did with a control.
- `event` receives every event before the controls see it.
- `lifecycle` is told when the app's state changes.
- `file_chosen` receives the answer from the file dialog.
- `tick` runs about ten times a second.
- `work` (1.10) is for what takes longer: it does a piece and says whether there is more. It is called again at once as long as there is, with keys, clicks and drawing in between, so a piece should take less than 50 ms.

`cx.set_title` (1.4) gives the window another title, such as the name of the file it shows. `cx.set_document` (1.19) says which file that is, by its whole path, or `""` for none: a person can have their windows opened again when they sign in, and the app is started with that path then, as with `run <app> <path>`. It gives the app no rights; it must be able to read the file. `aurora_sdk::args()` and `started_in()` (1.4) are the words after `run <app>` and the folder it was started from.

When matching on `Event` or `Action`, include a `_` arm. Later 1.x versions may add variants, and the `_` arm keeps your app compiling.

## Build, package, run, debug

1. **Build.**
   - `cargo build --release` in the app's folder; the program is `target/x86_64-unknown-none/release/<name>`.
   - Binaries target `x86_64-unknown-none` as static PIE, with stack canaries, KCFI and CET markings. The project's `.cargo/config.toml` sets this up.
2. **Package.**
   - An app package is the binary plus a manifest, like `userland/sdk/template/app.manifest`. The manifest gives its name, version, title and the permissions it asks for (`files.read`, `files.write`, `network`, …).
   - [APP-PACKAGES.md](APP-PACKAGES.md) covers signing, installation and updates.
   - To have it in an image you build, add `"app:<manifest>:<program>"` to the list in `scripts/build-media.sh`, as for the apps in `apps/`.
3. **Run.**
   - Type `run <name>` in the Terminal. A packaged app is started by its name.
   - Its window opens on the desktop of the person at the screen. Only their programs, or root's, may open windows.
4. **Debug.**
   - Everything an app prints with `say` / `Line::say` goes to the serial log, prefixed `proc:`.
   - QEMU runs (`scripts/run.sh`, `scripts/qemu-test.py`) show it live. `sdkdemo` logs every step this way.
   - `aurora_sdk::log::line("…")` adds a line to the app's own log, `~/Library/Logs/<app>.log` of the person running it. The kernel names the log after the calling app, so an app cannot write another's, and adds the time, the uptime and the pid. It needs no permission. Lines are cut at 240 bytes; past 64 KiB the log moves to `<app>.log.1`. In the Terminal, `applog show <app> [n]` shows the newest lines and `applog list` lists the logs. Never log secrets.
   - `aurora_sdk::log::Line` (1.13) is `Line::say` for projects of their own, which use `aurora-sdk` and nothing else.
   - `trace <pid>` or `trace run <app>` prints every system call the app makes, the way `strace` does. A crash leaves a report and a core file in `/var/log/crash/`; `scripts/symbolize.py` turns the report's offsets into function names (see [CONTRIBUTING.md](../CONTRIBUTING.md), section 4).
   - `display` in the Terminal shows the app-surface and app-service counters, refusals included.
   - Logic built on `appkit` (layouts, actions, dialogs) can be unit-tested on the build machine like any Rust crate. `appkit`'s own tests show how.

## Lifecycle

`Launching → Running ⇄ Background → Closing → Ended` (`appkit::lifecycle`).
- **Running:** the window is on the screen and has the keyboard focus.
- **Background:** another window has the focus.
- **Closing:** the person closed the window, or the app called `cx.quit()`. Save what must be saved now; the window is already gone or about to go.

A launch that cannot open a window ends at once. The runner reports each change once, through `App::lifecycle`.

## Input

`appkit::event::Event`:

| Event | Meaning |
|---|---|
| `Key(Key)` | Characters, arrows, Enter, Backspace, Escape, Tab, Shift-Tab, Home, End, Delete, and Ctrl+letter (Ctrl with digits and signs since ABI 1.37). `Key::Menu` (1.8, ABI 1.33) is the Menu key, or Shift+F10. |
| `Pointer` | Press, release and drag in the content's coordinates, with the buttons held. |
| `Touch` | Touch points. |
| `Scroll { x, y, by }` | The mouse wheel, `by` steps down or, for less than 0, up. The controls take it by themselves; an app that draws its own content reads it here. |
| `Focus(bool)` | The window took or lost the keyboard focus. |
| `Presented { seq, at_ms }` | Frame pacing (see GRAPHICS.md, "The surface contract"). |
| `Size { w, h }` (1.4, ABI 1.31) | The person made the window larger or smaller. The runner takes the new size and calls `App::resized`. |
| `Over { x, y }`, `Away` (1.9, ABI 1.34) | Text is dragged over the window, or left it. A text that can be typed in shows where it would go. |
| `DropText { token, x, y }` (1.9, ABI 1.34) | Text was dropped there (see "Drag and drop"). |
| `Menu { x, y }` (1.8, ABI 1.33) | The other mouse button was pressed there. A text opens its menu by itself; an app may show something of its own elsewhere. |
| `Closed` | The window was closed. |

Notes:
- Moves are sent only while a button that was pressed in the window is held. Hover is not reported.
- There is no touch-screen driver yet. With `Decoder::touch_from_pointer`, the primary button is reported as touch point 0, so a touch-first app also works with a mouse.
- Systems older than ABI 1.22 send clicks only. The decoder turns each click into a press and a release, so apps need not care.

## Controls

`appkit::ui::Ui` holds the controls. They are created with a `WidgetId` of the app's choosing:

| Control | Behaviour |
|---|---|
| `label` | Text. |
| `button` | Click, Enter or Space give `Action::Pressed`. |
| `text_field` | One line of text with a caret, Home, End and Delete. Ctrl-C copies, Ctrl-X cuts and Ctrl-V pastes: the runner moves the text to and from the system clipboard. With nothing selected, copying and cutting take all of it. Every change the person makes gives `Action::Edited`, a paste too (`Paste`, then `Edited`; before 1.4 `Paste` alone). |
| `check_box` | Gives `Action::Toggled`. |
| `list` | Rows, scrolled with the selection. Arrows, paging keys and clicks give `Action::Selected`; Enter, or a click on the selected row, gives `Action::Activated`. |
| `text_area` (1.2) | Several lines of text, broken between words. Enter starts a new line, Up and Down keep to their column, and the clipboard keys work as in a field. |
| `text_view` (1.2) | Several lines to read: they scroll and can be copied, not changed. |
| `image` (1.2) | The app's own pixels (0x00RRGGBB), shown whole and made smaller to fit. The text given with it says what it shows. |
| `menu_bar` (1.2) | A row of `appkit::menu::Menu`. An item gives `Action::Menu(id, menu, item)`. `-` draws a line between groups, and `Save\tCtrl+S` gives the item a shortcut that works while the menu is closed. `set_item_enabled` greys an item out. |
| `app_menus` (1.11) | The app's menus, on the bar at the top of the screen (ABI 1.35), or in a row at the top of the window on a system without that: the answer is how much of the window the row needs, 0 or 32. Items, shortcuts and `Action::Menu` are the same as in a `menu_bar`. `set_item_ticked` puts a tick beside an item. Use it once, for the whole app; `menu_bar` is for a row of menus inside the window. |
| `choice` (1.2) | One of several choices, picked from a list that opens. A choice gives `Action::Selected`. |

Other behaviour:
- **Layout:** `Column` stacks rows (`next`) and splits a row into equal cells (`row`).
- **Scroll bars (1.2):** a list or text area has one when it holds more than it shows. The handle is dragged; a press beside it moves a page. So does the mouse wheel, three lines a step (on ABI 1.29 and later). `scroll` moves it from the app, without moving the selection or the caret.
- **Selecting text (1.3):** the keys that move the caret select with Shift held (ABI 1.30 and later), Ctrl-A selects everything, and so does dragging over the text, on any system with pointer input (ABI 1.22). That works in `text_field`, `text_area` and `text_view`. Typing, pasting and `insert` replace what is selected; `insert(id, "")` takes it out. An app reads it with `selection` (from and to, in characters) and `selected_text`, and sets it with `select_text`. Only the control with the keyboard has a selection, and it ends when the focus moves on. A second press in the same place selects the word and a third the line, and going on from there with the button held takes whole words or lines (1.4); the runner tells `Ui` the time of each event with `time`.
- **The screen reader (1.3, ABI 1.30):** it follows the keyboard through the controls without the app doing anything: "Save, button", "Cover, choice, Forest", "Open..., menu item, 2 of 4". It takes the name of a control from its caption or placeholder, and from an image's text. `set_caption` names a list or a `text_view`, which show none. What is typed is never told, only how much. See [Accessibility](ACCESSIBILITY.md).
- **Page Up and Page Down (1.3, ABI 1.30):** they move a list or text by what shows, less one line.
- **Undo and Redo (1.4):** Ctrl-Z and Ctrl-Y in text fields and areas, and `undo`, `redo` and `can_undo` for a menu. Typing is undone a word at a time; a paste, a cut and a new line each stand alone. `set_text` starts anew: what was undone before it is forgotten. At most 500 changes and 1 MiB are kept for each control.
- **The menu of a text (1.8, ABI 1.33):** the other mouse button, the Menu key and Shift+F10 open one over text fields, areas and views, with
  Undo, Redo, Cut, Copy, Paste and Select All, or what of that applies. Each does what its key does and gives the same actions, so an app
  need not do anything. A press beside what is selected moves the caret there first.
- **Dragging text (1.9, ABI 1.34):** what is selected is dragged with the pointer, to another place in the same text, where it moves, or to
  another text, window or the Terminal, where it is copied. A text it is let go over takes it at that place as one step to undo, selects it and
  gives `Action::Edited`. The app need not do anything. Text in a `text_view` can be dragged away, but not dropped there. Escape gives a drag up.
- **Replacing (1.4):** `replace_found(id, text, with)` changes the place `find` marked, if it still has that text, and `replace_all` every place as one step to undo.
- **Finding (1.4):** `find(id, text, back)` selects the next place in a text, or the one before, and goes on from the other end. Small and capital letters are the same. The keyboard stays where it is: from a search field the place is only marked, and becomes the selection when the text gets the keys.
- **Tabs (1.4):** a tab goes to the next stop, every four characters. `set_tabs(id, true)` lets the Tab key type one in a text area; Shift-Tab still leaves it.
- **Changing the layout (1.4):** `set_rect` moves a control, and `set_visible` hides it from the screen, the keyboard and the screen reader.
- **Questions (1.4):** `set_about(id, text)` is said before the name of a control by the screen reader: "Replace letter.txt? Cancel, button".
- **What opens (1.2):** an open menu or choice lies over the other controls and takes every key and click. Escape, Tab or a press beside it closes it.
- **Focus:** Tab and Shift-Tab move the keyboard focus through every enabled control except labels and images. A press moves it too, except on a menu, so that a menu works on the control in use. While another window has the keyboard (`Event::Focus(false)`), the controls show no caret and no ring, what is chosen or marked in them is grey, and an open menu closes; `Ui::focus` stays as it was. High contrast keeps its colours.
- **Drawing:** `Ui` draws only what changed. The runner submits only those rectangles, under the surface contract (generation, stride, release on return).
- **Changing content:** `set_text`, `insert`, `set_checked`, `set_items`, `select`, `set_enabled` and `focus` change controls from the app. The read methods are `text`, `checked`, `selected`, `selection`, `selected_text`, `caret` and `focused`.

## Memory

`aurora_sdk::app_heap!()` gives the app a heap that grows as it is used. `aurora_sdk::memory_limit()` (1.18) says how many bytes
the app may have in all: a third of what the programs of all people may have together, which goes by the computer's memory (172 MiB
with 1 GiB installed, about 1 GiB with 4), and 16 MiB at least. On systems before ABI 1.41 it was 16 MiB everywhere. An app that
works with something large, such as a long table or a picture, asks before it begins, and says so if it does not fit: an allocation that fails otherwise
ends the app. `Vec::try_reserve_exact` answers instead.

## Files

Where an app may write:
- **Its own folders:** `aurora_sdk::data_dir(app)` (`~/Library/Application Support/<app>`) and `prefs_dir(app)`
  (`~/Library/Preferences/<app>`) are always open to it, whatever permissions it holds, and are made on
  first use.
- **Anywhere else:** the app needs `files.read` or `files.write` in its manifest. The person is asked the
  first time.
- **A program without a manifest:** it holds no permissions, so only its own folders are open to it. sdkdemo
  works this way.

Each call below goes through the file service, under the same checks as everything else: file permissions, labels, the app's permissions and its path limits. A refusal is `Errno::Acces` or `Errno::Perm`; `aurora_sdk::denied(e)` says which errors mean "not allowed".

| Call | Does |
|---|---|
| `aurora_sdk::fs::read(path, max)` | Reads a whole file. |
| `aurora_sdk::fs::File::open(path)` (1.5) | A file open for reading: `size()`, and `read_at(offset, buf)` for any part of it. It stays what it was when it was opened. Of a file of 256 KiB or more only the parts asked for are read, so it may be longer than fits in memory. |
| `aurora_sdk::fs::write(path, bytes)` | Replaces a file atomically, so readers never see half of it. |
| `aurora_sdk::fs::Writer::create(path)` (1.7) | A file written in parts, so it may be longer than fits in memory: `write(bytes)` as often as needed, then `finish()`. Until then nobody sees any of it. Dropped without `finish`, or after an error, it leaves everything as it was. |
| `aurora_sdk::fs::Writer::append(path)` (1.7) | The same, added to the end of a file: at most 32 MiB at one time (24 MiB on disks of other systems). |
| `aurora_sdk::fs::list(dir)` | Lists a folder. |
| `aurora_sdk::fs::exists(path)` (1.4) | Whether there is something there that the app may see. |
| `aurora_sdk::fs::remove(path)` (1.4) | Deletes a file or an empty folder. |
| `aurora_sdk::fs::make_folder(path)` (1.13) | Makes a folder in one that is there. `Errno::Exist` if something has that name. |
| `aurora_sdk::fs::Watch::new(path)` (1.14) | Watches a file, or a folder and what is in it, for changes made by anybody. `next()` gives the next `Change { path, what }`, or None, without waiting; ask in `App::tick`. `What` is `Made`, `Changed`, `Gone`, `Moved { from }`, `Properties`, or `Missed` when more happened than could be told. Changes come in groups, so wait a moment before you read the file. It never asks the person for a permission: it is `Errno::Acces` until the app may read there. At most 16 at a time. |
| `aurora_sdk::home()` | The home folder of the person running the app. |
| `aurora_sdk::data_dir(app)`, `prefs_dir(app)` | The app's own folders. |

An app that reads files from strangers should give up what it does not need before it opens the first one. `sandbox=app` in the manifest
does that for an app that stays in the home folder and `/public`. One that needs more, a USB stick for example, calls
`aurora_sdk::keep_to(app, &["/public", "/media"], write, net)` (1.13) at its start: from then on it reaches the home folder without
`~/Library`, its own folders and what the list names, and no other program, driver or, without `net`, network. It can't be taken back.
[Archive](../apps/archive/src/main.rs) does this.

The file dialog: `cx.open_dialog(tag, Mode::Open | Mode::Save | Mode::Any, dir)`. `Mode::Any` (1.13) is for an app that takes folders too.
- It is shown in the app's own window: folders first, an Up button, and a name field when saving.
- The path chosen, or `None`, arrives in `App::file_chosen(tag, …)`.
- The dialog lists only what the app itself may list.

## Networking and permissions

- `aurora_sdk::net` holds the connection calls: `net_open` (TCP or UDP, IPv4, IPv6, names), `net_send`, `net_recv`, `net_recv_from`, `net_listen`, `net_accept` and `net_close`.
- `net_send` takes up to 16 KB a call. `net_send_placed` is for programs that send much: the bytes already stand in the request buffer, after `NET_SEND_ROOM` bytes the call fills in itself, so they are not copied once more.
- The calls do not block. `net_wait` (ABI 1.24) sleeps until one of up to 8 connections is readable or writable, or a time passes (at most 60 s; 0 only looks). Use it instead of a loop of `net_recv` and `sleep`: a connection that is not open shows as `gone`.
- An app needs the `network` permission. The firewall's outbound rules apply.
- `aurora_sdk::permissions()` reports what the program may do at all (files, network, processes, messages). This comes from its system-call filter.
- An app's own permissions are checked call by call. The first time an app needs one it does not have, the person at the screen is asked.

## Date and time

| Call (1.6) | Does |
|---|---|
| `aurora_sdk::time::now()` | The date and time as the bar shows them: a `DateTime` with `year`, `month`, `day`, `hour`, `minute` and `second`. `None` on a machine without a clock. |
| `aurora_sdk::time::unix()`, `zone()` | Seconds since 1970 in UTC, and the minutes the machine's time zone is ahead of UTC (0 before ABI 1.32). |
| `DateTime::new(unix, zone)`, `.unix(zone)` | From seconds to a date and back. A date there is not gives `None`. |
| `.weekday()`, `.date()`, `.time()`, `days_in_month(year, month)` | 0 for Monday to 6 for Sunday, `2026-12-25`, `14:05`, and the length of a month. |
| `aurora_sdk::time::zones` (1.13) | The zones of the world: `find("Asia/Tokyo")`, `names()`, and how many minutes a zone is ahead of UTC at a moment, with summer time. |

They need no permission and make no system call. The time zone may change while the app runs, so ask for it each time.

## Clipboard, notifications, sound

| Call | Does |
|---|---|
| `cx.copy(text)` | Puts text on the clipboard: at most 16 KiB (2048 bytes before ABI 1.31), newlines kept. More is `Errno::Inval`, and Ctrl-X then leaves the text as it is. |
| `cx.paste()` | Reads the clipboard. |
| `cx.notify(title, body)` | Shows a notification with the window's title. At most one a second (`Errno::Again`); none while the screen is locked. |
| `cx.notify_with(&Notice { number, title, body, buttons, quiet })` (1.16) | A notification with up to two buttons of at most 16 characters. `number` is the app's own, from 1: another with the same number takes its place. `quiet` leaves the system's sound out, for an app that makes its own. Before ABI 1.39 it is a plain notification without buttons. |
| `cx.take_back(number)` (1.16) | Takes a notification away that no longer matters, on the screen and in the notification centre. `Errno::NoSys` before ABI 1.39. |
| `cx.play(path)` | Plays a sound or video file in the system player. The app must be able to read the file itself; anything else is `Errno::Inval`. |
| `cx.sound(frames)` (1.15) | Plays a short sound of the app's own once: 48 kHz, 16-bit, left and right in turn. What it played before in this way ends; an empty one does only that. `Errno::NoSys` before ABI 1.38. |
| `cx.print(path)` (1.12) | Opens the system's print sheet for a file the app can read, named from the root. The person chooses the printer, copies, paper and the rest there, or closes it; the app is not told which. Only while the window has the keyboard focus. What is printed is the file, so an app saves first. Printers take text, PNG, JPEG, BMP and PDF ([Printers](DRIVERS.md)); `Errno::NoSys` before ABI 1.36. |

The clipboard belongs to the window that has the keyboard focus. A window in the background gets `Errno::Acces` for both `copy` and `paste`: it can neither read nor replace what the person copied.

The clipboard is also emptied when the screen locks, when another person signs in, and 10 minutes after it was last set. The Terminal pastes its first line with Ctrl+V. `clipboard` in the Terminal says how much it holds and which window put it there (never what), and `clipboard clear` empties it.

What a button does is up to the app: `App::notice(cx, number, button)` tells it which was pressed, and its window stays where it is. A press on the notification itself brings the window to the front, and the app is told with `None`. Each can be pressed once and is then gone. Buttons are for what can be done without looking at the window (Clock: Stop, 1 more minute), and nothing may depend on them: a person may not see the notification, and it loses its buttons when the window closes. They cannot be pressed on a locked screen.

Notifications make a soft sound, once for several that come together, unless the person turned it off (the speaker on the bar, or `notifications sound off`) or Do Not Disturb is on.

Notifications are kept in the notification centre (click the clock). Do Not Disturb keeps them out of sight there; they are still kept. If an app stops with its window open (a fault, out of memory, or a panic), the person gets a warning, and the notification centre offers to reopen the app.

`aurora_sdk::sound` (1.15) has more: `bells(&[Note { at_ms, hz }])` makes a small bell of a few notes for `cx.sound`, and `Stream` is for
sound that goes on:

| Call | Does |
|---|---|
| `Stream::new()` | A stream; an app can have two at a time (`cx.sound` is one). `Errno::Again` if there is no room. It ends when it is dropped. |
| `.write(frames)`, `.room()` | Gives it sound to play after what it has. It holds 2.7 seconds, and `write` says how many frames it took. |
| `.play(on)`, `.forget()` | Starts it or stops it where it is; drops what was not heard yet. |
| `.heard()`, `.written()` | How many frames were heard, and how many given. `heard` is the clock for whatever is shown with the sound, right to 20 ms. |
| `.heard_here()` | Whether there is a sound card (`None` in the first moment). |

Several programs can be heard at once, and no permission is needed. How loud it is, the person says for all together; an app cannot change
it. While the screen reader speaks, everything else is quieter. What an app plays while somebody else is at the screen stands still
until its person is back.

## PDF documents

`aurora_sdk::pdf` (1.17, ABI 1.40) reads and draws PDF documents. A process of the system's own does it, one for each document, locked in so that it
can only compute ([ADR 0014](adr/0014-pdf-documents.md)): a document that is broken, or made to do harm, can end that process, not the app.

| Call | Does |
|---|---|
| `Document::open(path)` | Begins to read a document; it needs `files.read` for it. `Why::System(Errno::NoSys)` before ABI 1.40, `Errno::Again` if two are open. |
| `.step()` | What there is now, as a `Said`: call it from `App::work` until it gives None, and return `.eager()` from there. It never waits. |
| `.waits()` | Return it from `App::waits`, so that `work` is called as soon as there is an answer. |
| `.ask(Question::…)`, `.ask_first(…)` | Asks for a part of a page's picture (at most `PIXELS_MAX` pixels), its letters, its links, the places of a text on it, or the table of contents. One after the other. |
| `.forget(which)` | Takes questions back that no longer matter, also the one that is worked on. |
| `.unlock(password)` | After `Said::Locked`. |

`Said::Ready` has the title and the size of each page in points (1/72 inch). Pages count from 0. At `k` pixels for each point a page has `side(points, k)`
pixels each way. [PDF Viewer](PDF.md) (`userland/sdk/src/bin/pdfview.rs`) uses all of it; how it lays out pages and selects text is in `pdf/view`.

## Computing and drawing with shaders

`aurora_sdk::gpu` (1.24, ABI 1.46) runs shaders of the app's own: on the graphics card where the system can use one, elsewhere on the
processor, with the same results. A process of the system's own does it, one for each time it is started, locked in so that it can only compute
([ADR 0015](adr/0015-programs-and-the-gpu.md)): a shader that is broken or never ends can harm neither the app nor the screen. An app
needs no permission for it.

```rust
let mut gpu = gpu::start()?;                              // in App::build, say
let p = gpu.pipeline(include_bytes!("twice.spv"), "main");
let b = gpu.buffer(4096, Kind::Storage);
let g = gpu.group(p, &[(0, 0, b)]);                       // set 0, binding 0
gpu.write(b, 0, numbers);
gpu.run(g, &[], [16, 1, 1]);                              // workgroups
let answer = gpu.read(b, 0, 4096);
// in App::work:
while let Some(said) = gpu.step() { if let Said::Data(r, bytes) = said { if r == answer { /* there it is */ } } }
```

None of these calls waits. Everything is done in the order it was asked for, and may name what was made just before.

| Call | Does |
|---|---|
| `gpu::start()` | Starts a worker. `Errno::Again` if too many are at work (an app may have two); `Errno::NoSys` before ABI 1.46. |
| `.pipeline(module, entry)` | A compute shader in SPIR-V, as `glslangValidator -V` makes it of GLSL and `scripts/slang.py` of [Slang](AGX.md#shaders-in-slang), up to 250 KiB. What it may use is in [AGX.md](AGX.md#profile-1). |
| `.buffer(bytes, kind)`, `.group(pipeline, …)` | A buffer of zeros, and what goes to which binding: buffers, or images and samplers (`Bound`, 1.25). |
| `.write(…)`, `.run(group, push, count)`, `.read(…)` | Data into a buffer, work, data out of one; in whole words of 4 bytes. |
| `.drop_buffer(…)`, `.drop_pipeline(…)`, `.drop_group(…)` | Lets go of something. What still needs it keeps it. |
| `.step()` | What has come, as a `Said`; call it from `App::work` until it gives None. |
| `gpu::waits(&gpu)` | Return it from `App::waits`, so that `work` is called as soon as there is an answer. |

`Said::Ready` comes first and says whether it is the graphics card and how many bytes all buffers may have (48 MiB, less on a small computer);
`gpu.images()` says the same of images from then on (1.25). `gpu.abilities()` tells what can be asked for here (`Abilities`, 1.25): how large images, buffers and
workgroups may be, how many of each thing a pipeline may have, and what only some graphics cards do: marks, shaders for corners or pixels that write, a shader that gives colours for some
images of a pass and none for others, one that asks for the first corner or copy of its draw. What is in `Abilities::BASE` works on every computer, so an app that needs no more need not ask; one that does can choose another way instead of
being refused: `if gpu.abilities().is_some_and(|a| a.marks) { … }`. The same app gets other answers on another computer, or after the card was taken away.
`Said::Refused` names what could not be done and why, with the word of the module for a shader; the rest goes on. After `Said::Lost` everything
is gone, because the card's driver was started again or a piece of work took more than 5 seconds: start another worker. A long picture is
therefore computed in pieces of some 50 ms, which also lets the app answer the hand in between. [Fractals](../apps/fractals)
(`apps/fractals/src/main.rs`) does all of this. `aurora_sdk::time::uptime_ms()` measures how long something took.

Drawing (1.25) has two shaders, one for the corners of triangles and one for the pixels in them:

| Call | Does |
|---|---|
| `.image(width, height, format)`, `.depth_image(width, height)` | An image of colours, clear at first, and one that holds how near things are (`.depth_stencil_image(…)`: with a mark for each pixel). All images of an app may have 96 MiB together (less on a small computer without a graphics card), 4 bytes a pixel (8 with marks), and up to 16384 pixels a side. |
| `.upload(image, area, pixels)`, `.download(image, area)` | Pixels into a part of an image, and out of it as `Said::Data`. Those of a depth image are floats, and cannot be put in. |
| `.frame(image, area)` | A picture to show: it comes as `Said::Frame`, and `ui.set_frame(id, frame)` puts it into an image of the window. For a large one that is much less work than `.download`. It is for images of 8 bits a colour. Let go of a frame that is not shown any more: its memory is used for the next ones. |
| `.texture_of(width, height, format, pixels, space)` | A texture with all smaller sizes of itself, each half as large, made from these pixels: of colours the light is mixed (`ColorSpace::Srgb`), of any other map the numbers (`Encoded`). Shaders only read it. It takes a third more memory. |
| `.texture(width, height, format, sizes)`, `.upload_level(image, n, area, pixels)` | The same with sizes the app fills itself; clear at first, size 0 is its own. |
| `.copy(image, area, to, size, at)` | Colours from a part of an image to a place in another one of the same format, or in one of the sizes of a texture. Nothing of it comes to the app. |
| `.render(vertex, fragment, drawing)` | A pipeline that draws. `Drawing` says what a corner has in which buffer, and how triangles are drawn: which side is shown, depth, marks, blending, smooth edges, the format of the image. |
| `.pass(Pass { … })` | Draws, one `Draw` after the other, on an image; all of them or, if one is refused, none. `Said::Done` comes when they are done. |

What was drawn can be a texture (`Bound::TextureAndSampler`) for the next pass, and a shader that computes can write images of `Format::Rgba8` (`rgba8` in the shader) and `Format::Rgba16F` (`rgba16f`).
An image cannot be used in two ways at once: not read by a pass that draws on it. The conventions are those of Vulkan: x and y from
-1 to 1 with the top at -1, depth from 0 to 1. Where a colour is light and where it is numbers (`ColorSpace`) the app says itself.

Marks (a stencil buffer) are numbers from 0 to 255, one for each pixel, that say where is drawn: a pipeline with a `Stencil` compares the
`mark` of the draw with the one that is there, and may change it, by the side a triangle shows. So a shape cuts out what is drawn after it, or an outline
goes round it: draw it once with `StencilOp::Replace`, then a larger one where the mark is another (`Compare::NotEqual`).

A texture that is seen from far away, or small, flickers and shows patterns that are not there if a pixel takes one of many of its pixels. With
smaller sizes of itself (`.texture_of`) `texture()` in a shader for pixels takes the one that fits, and `Sampler::between` says whether two are mixed.
On the processor such a draw takes a quarter longer, or two thirds where two sizes are mixed. A few graphics cards refuse such textures (`Error::Limit`); use `.image` with `.upload` then.

Smooth edges: pipelines with `samples: Samples::Four` look at each pixel in four places, and a pixel at an edge gets a colour between. All pipelines of
such a pass have them. It has no `depth_image`: depths and marks are its own and begin with `Load::Clear`, as the colours do. While it is drawn it takes
16 bytes more for each pixel, up to 48 with depths and marks, of the memory for the app's images (`Error::Limit` where there is not so much).
On the processor it takes a fifth to a half longer than one with a sample for each pixel. So an app draws like that when the picture stands still.

Several pictures at once: what a shader for pixels gives at `layout(location = 1)`, `2` and `3` goes to the images in `Pass::others`, which are as large
as the first; the pipeline names the format of each in `Drawing::others`. A shape is drawn once then, and leaves its colour, which way it
faces and anything else a later pass wants to know about each pixel. In all it is less work than a pass for each picture.

How much to draw a shader can say itself: `Draw::counts` names a storage buffer with the numbers of corners and copies, for one draw or for many that follow each other there, `.run_counted(group, push, (buffer, at))` one with the numbers
of workgroups. So a first shader looks which of many things are in sight, and only those are drawn, without the app waiting for the answer. The numbers are
checked like the app's own.

Light brighter than white: an image of `Format::Rgba16F` keeps numbers of 16 bits, so highlights, glow and the sum of many lights are not cut off at 1, and dark
shades do not show steps. It takes 8 bytes a pixel, holds light (its `space` makes no difference), and is no picture yet: a last pass draws from it on an image of
8 bits, with a curve that brings the light into what a screen can show. `gpu::to_half` and `gpu::from_half` turn numbers for `.upload` and from `.download`.
Two devices may differ by a thousandth in it.

Write `Drawing`, `Draw` and `Pass` with what is different and the rest from `new`: `Pass { draws, ..Pass::new(image, area) }`. Later versions
may add fields to these three, and an app written like that goes on compiling.

The results are the same on a graphics card and on the processor but for the last bit at edges and in mixed colours. An index beyond the
corners of its buffer refuses the pass on the processor; a graphics card takes zeros for that corner instead. The processor needs
milliseconds where a card needs microseconds, so an app that has none (`Said::Ready`) draws small while something moves.
[Models](../apps/models) shows how: `scene.rs` has the shaders and images (the lines of its grid are as wide far away as near, by `fwidth`), and `logic/src/pace.rs` chooses how finely to draw by how
long the last picture took.

## Drag and drop

Text fields and areas give and take text by themselves (1.9). For its own things an app calls `cx.drag(text)` while the button is
held that was pressed in its content, at the first `Pointer` move, for example. From then on the press belongs to the system, and the answer is the
number the text has if it comes back to the same window. Text let go over the window arrives as `Event::DropText { token, x, y }`, and
`cx.take_text(token)` answers it once; if the app does not take it in `App::event`, the control there does.

A file dragged out of Files and let go over the app's window arrives as `Event::Drop { token, x, y }` (ABI 1.23):

```rust
Event::Drop { token, .. } => {
    if let Ok(path) = cx.take_drop(*token) {
        let data = fs::read(&path, 64 * 1024);   // allowed once, within a minute
    }
}
```

- `take_drop` answers the path once per token.
- The app may then open that one file for reading once, within a minute. This works even where its permissions would not reach, because the person chose to hand it over. A second read needs the app's own permissions again.
- Path limits (`unveil`, sandbox profiles) still apply.
- Before ABI 1.23 there are no drops: `take_drop` answers `Errno::NoSys`, and `Features::drop` is false.

## Appearance

- `cx.theme()` returns an `appkit::theme::Theme`: light or dark, the person's accent colour, whether to animate, and the text scale, which follows the magnifier.
- The runner applies it to the controls when the window opens, and again each time the window takes the focus.
- `cx.refresh_theme()` asks the system again at any other time.
- `Theme::palette` gives the colours for anything the app draws itself. With high contrast (`Theme::contrast`, 1.25) they are black, white and yellow; give what you draw an outline then, for no shadow or shade shows where it ends.

## Languages

An app is in the person's language as far as it brings its texts in it (1.20). The source has them in English, and a table has the
same in other languages:

```rust
static TEXTS: Words = Words { languages: &["de", "fr"], rows: &[
    &["Your name", "Ihr Name", "Votre nom"],
    &["Hello, {}", "Guten Tag, {}", "Bonjour, {}"],
] };
impl App for Starter {
    fn words(&self) -> Words { TEXTS }
    …
}
```

- `ui.tr("Your name")` gives the text in the person's language, and as it is if the table lacks it.
- `ui.tf("Hello, {}", &[&name])` does the same for a text with names or numbers in it. In languages written from the right a name in
  Latin letters stays in one piece.
- `ui.menu("File", &["Open...\tCtrl+O", …])` makes a menu with its title and items translated. The keys stay.
- `App::title` is looked up by itself, for the title the window opens with.
- `ui.language()` is the `Locale`: `int`, `fixed`, `date` and `time` write numbers, dates and times as people do there.

The SDK has the words that most apps need (`appkit::words::COMMON`: File, Edit, Open..., Save, Cancel, why a file could not be read), and
its own parts follow by themselves: the file dialog and the menu of a text. A language is named by its tag, `de` for every German or
`pt-BR` for that one alone. The desktop has English, German, French, Arabic and Hebrew today.

The language is the one the person has when the app starts. An app that runs keeps its own until it is started again.

Arabic and Hebrew show in every program's window. In a text field or area each paragraph goes the way its first letter says: from the
right it begins at the right edge, Left goes on in it and Right goes back, and what is selected is marked where it is read, in two
places where the direction changes in between. An app has nothing to do for that.

For a person whose language is written from the right the window is laid out from the right too (1.22). An app puts its controls where
they go in a window read from the left, as before, and each then stands as far from the right edge as it was put from the left one:
labels and the rows of a list begin at the right, scroll bars and the arrow of a choice are on the left, and menus run and open from the
right. For an app that needs to know:

- `ui.set_mirrored(id, false)` keeps a control where it is put, as the digits of a keypad are. Whatever shares its row must stay too.
- `ui.place(id)` is where a control stands in the window. Pointer events count like that, and `widget(id).rect` is what the app gave.
- `ui.mirrored()` says how the window is laid out, for a picture of an arrow, say.

## Screens with small pixels

On a screen with small pixels everything is drawn larger, with 1.25 to 3 pixels for each point (GRAPHICS.md, "The size of everything").
An app need not know: sizes, places, clicks and `Rect`s count in points everywhere, and the runner has the controls drawn with
all the pixels there are (1.23, on ABI 1.45). A picture given to `ui.image` keeps its size in points and shows as many of its pixels
as fit there.

An app that makes a picture itself, a page or a chart, can make it for the screen:

- `ui.pixels(points)` says how many pixels there are for so many points, and `ui.scale()` the same as a percentage (100, 125, ... 300).
- `ui.fine_image(id, w, h, px)` shows a picture pixel for pixel. Its size on an ordinary screen is that of `set_image`.
- `App::resized` is called when the screen has another scale, also with the size there was: that is the time to make it anew.
  Until then the old one is shown as large as it was.

Pictures, PDF Viewer and Clock do this (`userland/sdk/src/bin/pictures.rs`, `apps/clocks`). A window uses no more than a quarter of the
memory the app may have (`memory_limit()`): a large one on a small computer has fewer pixels, and is enlarged from those.

## Compatibility

| Version | Rule |
|---|---|
| SDK version | `appkit::SDK_VERSION` is 1.25 (1.1 added drag and drop; 1.2 text areas, menus, choices, images and scroll bars; 1.3 selecting text, Page Up and Page Down, and the screen reader; 1.4 undo, finding, tabs, double presses, and windows that change their size and title; 1.5 files read in parts; 1.6 the date and time; 1.7 files written in parts; 1.8 the menu of a text; 1.9 dragging text; 1.10 long work in pieces; 1.11 the app's menus on the bar; 1.12 printing; 1.13 limiting oneself, new folders, choosing a folder, the time in other places, and what a project of its own needs; 1.14 watching files; 1.15 sound of its own; 1.16 notifications with buttons; 1.17 PDF documents and password fields; 1.18 as much memory as the computer has for one program; 1.19 the file that shows in a window; 1.20 the person's language; 1.21 double presses as the system counted them; 1.22 windows laid out from the right; 1.23 windows as sharp as the screen; 1.24 computing with shaders; 1.25 drawing with them, and `Theme::contrast`). Apps built against 1.x keep compiling and running with every later 1.y. `appkit/tests/api_v1.rs` pins the 1.0 interface, signature by signature, so a breaking change fails there. |
| Supported systems | ABI 1.15 and later (`appkit::compat::MIN_ABI`). `Features::for_abi(aurora_sdk::abi_minor())` says what a system offers, and the runner checks it. |
| Older systems | Before 1.21 there is no resize or presentation feedback; the runner falls back to plain commits. Before 1.22 there is no clipboard, notifications, appearance or sound: those calls answer `Errno::NoSys`. Before 1.23 there is no drag and drop, before 1.29 no mouse wheel, and before 1.30 no Page Up and Page Down, while the arrow keys come without Shift and the screen reader knows only the window's title. Before 1.31 windows keep their size and title, before 1.33 there is no menu of a text, before 1.34 no text is dragged, before 1.35 an app's menus are in its window, before 1.36 an app cannot print, before 1.37 Ctrl with a digit or a sign does not reach it, so a shortcut like `Ctrl+1` does nothing there, and files on other disks (`/media`) cannot be watched, before 1.38 it has no sound of its own, before 1.39 its notifications have no buttons, before 1.40 there are no PDF documents, before 1.41 an app has 16 MiB at most, before 1.42 it is started again without its file, before 1.43 it is in English, and before 1.45 its windows are enlarged on screens with small pixels. |
| How it is tested | `appkit` has host tests (48, plus the API tests). The QEMU display suite (`sdk_app` in `scripts/qemu-test.py`) runs `sdkdemo`, which checks the services itself. The suite then drives it as a person would: typing, clicks, the clipboard keys, a notification, the save dialog, losing and regaining the focus, and closing it. It drives `sdkpad` as well (`sdk_pad`), and the accessibility suite does with the screen reader on (`accessible_app`). |

## The samples

The apps in [`apps/`](../apps) (Calculator, Archive, Clock, Fractals and Models) are built with the SDK alone, as anybody's would be
([what each shows](DEVELOPERS.md#2-write-the-app)). The QEMU suite `apps` installs and uses them. The others are part of the SDK's own crate:

`userland/sdk/src/bin/sdkdemo.rs` uses every service of the SDK, and the QEMU display suite drives it:
- a text field;
- Copy, Paste, Notify, Save… and Open… buttons;
- a check box and a list.

`userland/sdk/src/bin/sdkpad.rs` is a small notepad with what 1.2 and 1.3 added: menus with shortcuts, a text area
with parts of it cut, copied and pasted, a choice and a picture. It keeps its text in its own folder.

`userland/sdk/src/bin/edit.rs` is the system's [Text Editor](TEXT-EDITOR.md), a whole app with what 1.4 added. `pictures.rs` beside it is [Pictures](PICTURES.md), which shows how to do long work (1.10) and draw its result, and `pdfview.rs` is [PDF Viewer](PDF.md).

## Not yet

- **Rich text and more controls:** sliders, tables and text in several styles are not done.
- **Accessibility:** what an app draws itself is an image with a text to the screen reader. An app cannot describe parts of it yet.
- **Drag and drop:** files can be dragged into an app but not out of one.
- **Sound:** an app cannot record, and there is no part of the SDK that reads sound files.
- **Language bindings:** there are none. The SDK is Rust only.
