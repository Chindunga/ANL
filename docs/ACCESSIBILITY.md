# Accessibility and localization

This page covers roadmap §11.4: what the desktop exposes to assistive technology, which settings exist, and how
languages, scripts and keyboard layouts are handled. For each item it says where the code is and what tests it.

## Accessibility tree

`gfx/src/a11y.rs` defines `Node`, which has:
- a role: desktop, menu bar, toolbar, button, window, search, list, list item, dialog, text field, status, tab,
  check box or slider, and in program windows label, image, menu, menu item or choice;
- a name, a value and a bounding box;
- state bits: focused, selected, minimised, checked, not checked, disabled;
- a position ("2 of 6");
- children.

`Desktop::a11y_tree()` builds the tree from what is on screen:
- **Lock screen:** a sign-in dialog with the people list, the field and the buttons for sleep, restart and shut down.
- **Bar:** the menu bar, with the clock as a status.
- **Shelf:** a toolbar with a button for each app that is kept there or open, each with its position; one that is open says `running`, one whose window has yet to come `starting`.
- **Windows:** front window first. They contain:
  - Terminal: its command line;
  - the system's other windows (Files, Notes, Player, Software, Task Manager, Settings): every control and what the window
    says, each where it is (below);
  - a program's window: its controls, as the program describes them (below).
- **Overlays:** Find (search field and results), the permission and administrator prompts with their buttons, the
  notification centre, the window switcher, and the current notification.

At most one element is focused. Each window marks its focused element; when nothing in a window is marked, the
front window itself carries the focus. A modal surface (the shelf in keyboard mode, Find, a prompt or the
switcher) takes the focus from windows.

**The system's windows (2026-12-25).** `gfx/src/desktop/controls.rs` lists the controls of each: its tabs, its list, its
fields and its buttons. The list is the only description there is. The reader names controls from it, Tab goes through
it, the outline is drawn around the place it gives, and Enter presses that place through the code that handles clicks, so
a control cannot look, sound or act differently by keyboard. `gfx/tests/controls.rs` opens every window, goes round with
Tab, and presses every point beside the controls with the pointer: nothing may happen, or a control is missing.

**Caret.** The Terminal command line reports its caret position when the caret is not at the end, for example
"12 characters, caret at 4". Notes reports the line it shows ("line 3 of 40"). Both are positions only, never
text.

**Secrets.** Secret text fields report only their length ("4 characters"), never the characters. This covers
the PIN fields and the Terminal command line, since a command such as `become alice 1111` carries a PIN.

**Program windows (2026-12-25).** A program tells the desktop what is in its window with `SURF_ACCESS` (ABI 1.30,
the format is in `abi/syscall.rs`): one line per control with its role, state, place, name and value. An app built with
the SDK needs to do nothing: the runner describes the standard controls whenever they change (`appkit/src/access.rs`),
open menus and lists of choices included. The desktop trusts none of it:
- a description that is not in the format, too long or with a role that is the desktop's own is refused;
- places are kept inside the window, and at most one control has the focus, and that only in the front window;
- control characters are taken out, so that a name cannot forge a line of the log.

What a person typed or keeps in a program is not logged. Text fields report how much they hold, where the caret is and how
much is selected. Labels, list rows, the choice made and the line shown of a text to read are marked as the person's
content: the reader says them and the caption shows them, while the tree and the log have `…` or leave them out.

`a11y tree` in the Terminal prints the tree and writes it to the log, one `a11y:` line per element:

```
desktop "AuroraOS"
  toolbar "Shelf"
    button "Files" (1/6)
    button "Terminal" = "running" [focused] (2/6)
  window "Terminal"
    textfield "Command line" = "0 characters"
```

## Screen reader

Turn the reader on in Settings > Accessibility or with `a11y reader on`. After every input and every shell
command, the desktop announces the focused element if it changed. The announcement is the element's name,
role, value, state and position, in the current locale's language. For example: "Settings, button, 4 of 6",
or in Arabic "الملفات, زر, ١ من ٦".

When the keyboard comes to another window, dialog or tab, that is said first ("Task Manager, window", "Processes, tab,
selected, 2 of 4"), then the control. What a control answers is said too: an error, a question ("End PID 2? Confirm to
proceed.") or a result in a line of the window. Numbers that change by themselves, such as the CPU use in the Task
Manager, are not said again.

Each announcement does two things:
- it is shown in a caption strip under the bar;
- it is written to the log as a `reader:` line.

New notifications are announced once, whatever has the focus, including the welcome after sign-in. This
works like a live region.

Speech is being added in stages (2026-12-23). The synthesizer exists: the `speech` crate (`aurora-speech`,
no_std, host-tested, all written for AuroraOS) turns English text into phonemes and phonemes into 48 kHz
sound. Words are found in a list of about 150 irregular and common interface words, or else by letter rules;
numbers up to 999 are said as words and longer ones digit by digit; short all-capital words are spelled out
("USB"); commas and full stops become pauses, and a question rises at its end. Sound comes from a formant
synthesizer: a glottal pulse through three resonators for voiced sounds, band-passed noise for fricatives
and bursts. It sounds robotic. Only English is spoken: words in other scripts are passed over (the caption
still shows them). `cargo run -p aurora-speech --example say -- out.wav "Files, button, 1 of 6"` writes what
it says to a file.

The reader speaks through `speechd` (2026-12-23), a daemon initd starts and restarts (unit `speechd`). The
kernel gives it its own account (speech, uid 908), the console, memory and messages only, and the speech port
(`abi/speechipc.rs`, `kernel/src/speechport.rs`). Each `reader:` announcement goes to `speechd` as text;
`speechd` plays its sound like any other program, in a stream that `soundd` mixes with the others
([DRIVERS.md](DRIVERS.md#hd-audio-sound-ring-3)). Announcements from
one step are said together, and of several about the same element only the last ("Command line, text field,
4 characters", not each count on the way); the next step cuts them short. While it speaks, everything else that plays
is 12 dB quieter and goes on; until 2026-12-26 the reader was silent as long as the Player was open. A long announcement goes
in parts of 119 bytes (it was cut there before, and not said at all if the cut fell inside a letter). Without `speechd` the
reader shows captions only. The QEMU media boot turns the reader on and finds the announcement, bit for bit, in what the
emulated card played (the host makes the same sound with the same crate), alone and over a sound the Player plays.

Not yet: voices for other languages, a speaking rate or voice setting, and braille.

## Keyboard operation

These parts work without a pointer:
- **Menus:** Super+F10 opens the first menu on the bar. Left and Right go to the next menu, Up, Down, Home and End to an
  item, a letter to the next item that begins with it; Enter or Space chooses, Escape closes. What cannot be used now is
  passed over. The screen reader reads each item with the keys that do the same. Help > Keyboard Shortcuts lists the
  desktop's keys, and Up and Down read them one by one.
- **Keys of your own:** in that list Enter waits for other keys for the chosen line; Delete brings the standard ones back.
  Lines without a key can have one: an app, or Dark Appearance. A key needs Super or Alt, or is one of F1 to F12. If it does
  something else already, the list says what, and waits for another. `keys` does the same in the Terminal of a test system,
  for files and folders too (`keys ~/notes.txt Super+J`, `keys default`). They are kept for each person in `~/.aura-prefs`; on
  the sign-in screen the standard keys hold. Keys that go together (Super+1 to Super+4, Super+Shift with an arrow) and those
  inside a window stay as they are.
- **Volume:** the keyboard's keys for louder, quieter and mute work everywhere, also on the sign-in screen, and the play key
  reaches the Player from any window. The screen reader says the new volume. Keyboards without such keys: Go > Volume opens the
  panel (the arrow keys, Page Up and Page Down, Home and End move the slider, Tab goes to the mute button), and Help > Keyboard
  Shortcuts can give Louder, Quieter, Sound off or on and Play or pause keys of their own.
- **The menu for what is chosen** (that of the other mouse button): the Menu key or Shift+F10. In Files it is for the chosen
  items, or for the folder if none is; in the Terminal, Notes and the texts of programs for the text; in other windows for the window.
- **The Terminal's text:** Shift+Up and Shift+Down select lines from the last one upwards, and the screen reader reads
  the line they come to. Ctrl+Shift+C copies, Escape lets go. Edit > Select All takes everything.
- **Controls:** Tab and Shift+Tab go through the controls of the window in front, and around again. An outline shows where
  the keyboard is. Enter or Space presses a button or a switch; the arrow keys, Home and End move in a list and in a row of
  tabs or choices. Ctrl+Tab and Ctrl+Shift+Tab go to the window's next and previous tab from anywhere in it. Clicking in
  the window takes the outline away.
- **Shelf:** Super+F6 enters it. Then Tab, Shift+Tab, the arrow keys, Home and End move; Enter or Space opens;
  Shift+F10 or the Menu key opens the item's menu (its windows, Keep on the Shelf, Move Left and Right, closing), which does all that dragging an icon does; Escape leaves.
- **Windows:** Alt+Tab and Alt+Shift+Tab switch, Alt+F4 closes, Super+Up maximises or restores.
  - Super+Left and Super+Right fill a half of the display; again, its upper quarter, then its lower one. Super+Down puts
    the window back, and minimises one that was not placed. A window that cannot be that large or small stands in the
    middle of its part.
  - Super+Shift with an arrow key takes the window to the display on that side, to the same part of it.
  - Alt+F7 moves the window with the arrow keys and Alt+F8 sizes it: 16 pixels a step, one with Shift. Enter keeps it,
    Escape puts it back, and anything else (another window, a click) keeps it and goes on. The screen reader says what the
    keys do, and after each step where the window is or how large.
  - The Window menu has all of these but the quarters and the displays (`gfx/src/desktop/place.rs`).
- **Desktops:** Super+Ctrl+Left and Super+Ctrl+Right go to the desktop before and the next one, with Shift the window goes
  along, and Super+1 to Super+4 go to one. The screen reader says its name. See [Several desktops](GRAPHICS.md#several-desktops).
- **Screenshots:** Print takes the screen, Alt+Print the window, Shift+Print an area; on keyboards without that key it is
  Super+Shift with 3, 5 and 4. The arrow keys move the area and size it with Shift, Home, End, Page Up and Page Down take it
  to the edges, Enter takes the picture and Escape gives it up. The screen reader says where the area is and how large.
- **Find:** Super+Space opens it.
- **Edit:** Ctrl+E in Notes opens its document in the [Text Editor](TEXT-EDITOR.md).
- **Print:** Ctrl+P in Files (for the chosen file) and Notes. Up, Down, Home and End choose the printer, Enter
  prints, Escape closes; the screen reader reads each printer with its address.
- **Escape:** closes Settings, Notes and Files (in Files, the first Escape clears the selection).
- **Files:** Home and End jump to the first and last item, and what is chosen is scrolled into view. Page Up and Page
  Down scroll by a page. A letter goes to the next item that begins with it.
  - Tab comes to the way folders are shown (cards or a list) and to the headings to sort by; the arrows go along them and Enter
    chooses. The screen reader says which one is chosen and whether it is ascending or descending. The View menu has both, too.
  - Space shows a quick look at what is chosen, and takes it away again. The arrows go on to the next one, Page Up and Page Down move the text,
    Tab goes to Open and Close. The screen reader says the name, what it is, and reads how a text begins.
  - Ctrl+N makes a folder, F2 gives another name; Ctrl+C, Ctrl+X and Ctrl+V copy and move. Delete puts things into the
    trash can, Shift+Delete deletes for good after a question. Put Back and Empty Trash are in the File menu.
  - Shift with an arrow, Home or End chooses several items, Ctrl+A all. The screen reader says how many are chosen, and each
    item in the list says whether it is.
    In the sheets, Tab goes from the name to the buttons.
  - The Stop button of a long copy has how far it is as its value, and the screen reader says how it ended.
- **Notes:** Home and End go to the first and last page, Page Up and Page Down by a page.
- **Magnifier:** Super+= zooms in, Super+- zooms out, Super+0 turns it off. See [Magnifier](#magnifier).
- **Software:** typing searches from anywhere in the window. Up and Down choose an app, Enter opens its page, Escape goes
  back.
- **Notifications:** Super+N opens them; Up and Down go through them, Left and Right along the buttons of one, Enter presses the
  button, Tab goes to Clear and Do Not Disturb, Escape closes. The reader names the button Enter would press.
- **Wi-Fi:** Go > Wi-Fi Networks opens the list of networks; Disconnect is below it.
- **The sign-in screen:** Left and Right choose the person. Tab and Down go to the buttons for sleep, restart and shut
  down; typing goes to the field again.
- **Settings:** Ctrl+Tab for its pages, Tab for what is on one.
  - Permissions: the arrow keys, Page Up and Page Down choose the app, Tab goes to its switches.
  - Appearance: Up and Down choose a row (mode, wallpaper or accent); Left and Right change it.
  - Accessibility: Up and Down choose a row; Left, Right, Space or Enter change it.

**Held keys (2026-12-25).** One repeater in the kernel (`kernel/src/keyrepeat.rs`) serves every keyboard. After a moment in which the whole computer
stood still it waits a little before a key types again, so that the keyboard's driver can first say that it was let go. How it works: USB keyboards only
tell which keys are down, and what a PS/2 keyboard repeats by itself is left out. The last key pressed repeats until it is
let go, another one is pressed, or its keyboard is pulled out. Several USB keyboards count as one (`kernel/src/together.rs`):
a modifier held on one, a sticky one for instance, counts for a letter on another. The desktop is told that a key is held, and lets it go on
only where that is meant: moving, and typing or deleting in text. A held Enter does not run a command twice, and a held
Enter, Space or letter does not confirm the question its first press raised. The same goes for the buttons of a program.

The QEMU `accessibility` suite does all of this with keys only, over USB and over PS/2.

## Settings

Settings > Accessibility, or `a11y` in the Terminal:

| Setting | Values | Effect |
| --- | --- | --- |
| Screen reader | on, off | Captions and `reader:` lines. |
| Text size | 100, 115, 130, 150, 200% | What is there to be read, in the Terminal, Notes and a quick look, grows as far, and its lines move apart. Words on buttons, in rows and title bars grow to 150% (`Fonts::set_scale`, `Fonts::reading`). |
| Magnifier | off, 2x, 3x, 4x | The same as `a11y zoom <1..4>` and the keys below. |
| High contrast | on, off | White on black, a yellow accent, nothing shows through, and an outline around every window, card and control (`gfx/src/surface.rs`), a thick one around the window that has the keyboard. Words have at least 7 to 1 against what they are on; in the other looks 4.5 to 1 (test `legible`). Programs are told to use dark mode, and `Theme::contrast` tells them this one. |
| Reduce motion | reduce, full | Turns animations off. |
| Language and formats | the six locales below | The same as `locale <tag>`. |
| Keyboard layout | the layouts in use | Opens the list in Settings > Region. |
| Key repeat | off, slow, normal, fast | How soon and how fast a held key types again: after 1 s, 0.5 s or 0.3 s, then every 120, 40 or 20 ms. |

Text size enlarges letters alone. Settings > Appearance enlarges everything, windows, controls and letters alike (100 to 300%; see
"The size of everything" in [GRAPHICS.md](GRAPHICS.md)).

Each change goes through the shell, which saves it for the signed-in person in `~/.aura-prefs` (one
`key value` per line). Light or dark, the wallpaper and the accent colour are kept there too (keys `mode`, `wallpaper`,
`accent`, `scale`, and `picture` for the file of one's own). The settings come back at sign-in. Another person starts from the defaults plus their
own saved choices. While a person's home is still locked (encrypted and not yet unlocked), a change applies
for the session but cannot be saved.

Settings > Region has the language and the keyboard as well, and the system's time zone and name, which an administrator
can change. The language shows how it writes a date, a time and a number. Typing finds a time zone by a part of its name,
and Enter takes it; the page then says whether the system has it. A switch lets others on the network find the computer by its name, and says by which. An
administrator sets the date and the time in a field: digits fill it part by part, Left and Right go between the parts, Up and
Down change one, Enter sets the clock. It is not available while the network sets the clock. The page's layout is in `gfx/src/region.rs`. The host test
`settings_region` and the services suite go through it.

Settings > Printers works by keyboard alone as well: Up and Down choose a printer, Tab goes on to its buttons, the search, what
it found and the address. The reader says of each printer what it said of itself, and reads a certificate's SHA-256 in fours.
The print sheet's copies, paper, sides, colour and pages are controls of their own, changed with Left and Right or by typing.

The Settings tab names and the Accessibility row labels come from the message catalogs, so they follow the
language.

## Magnifier

The magnifier enlarges the primary display 2, 3 or 4 times (Super+= and Super+-; Super+0 turns it off). It works on the
sign-in screen and with a question in front, too.

- **With the pointer** it shows the part of the screen around the pointer. The point under the pointer stays where it
  is, so a click goes where it looks to go.
- **With the keyboard** it goes to what has the keyboard: the control, row or menu line, and in text the caret, also in
  the Terminal and in programs made with the SDK. It moves only as far as it must, with a margin. The next movement of
  the pointer takes it back to the pointer.
- **Its edges are smooth:** each pixel is mixed from the four nearest to it (`gfx/src/enlarge.rs`), so letters and slanted
  lines have no steps. View > Smooth Edges When Enlarged, or `a11y smooth off`, repeats each pixel instead.
- **It is kept** for the person who chose it, like the other settings. A choice made on the sign-in screen is for
  whoever signs in next, and is kept for them.

The desktop chooses the place from its accessibility tree, so what the screen reader reads is what the magnifier shows.
The kernel enlarges the finished picture and checks that the place is on the screen. A program that does not say where
its caret is (`SURF_ACCESS` in [SYSCALLS.md](SYSCALLS.md)) gets its field or window shown from the start.

Not yet: text drawn anew at the larger size (it is the finished picture that is enlarged), a lens or docked view, and
extended displays.

**Text size limits.** Built-in windows keep their layouts, so words on controls stop growing at 150%; a word that would not fit on its button is written as large as fits, and
long names end with three dots earlier. The questions for permission and admin rights grow with their letters. `gfx/tests/apart.rs` goes through every window at each size and fails when
two words are over each other or one is cut off. For larger controls, choose the size of everything (Settings > Appearance).

## Locales and message catalogs

The `intl` crate (`aurora-intl`, no_std, host-tested) provides six locales: en-US, en-GB, de-DE, fr-FR, ar-EG and
he-IL. Each locale defines:
- decimal and grouping separators;
- date order and separator;
- a 12-hour or 24-hour clock;
- month and weekday names;
- native digits (Arabic-Indic for ar-EG);
- text direction;
- CLDR plural rules (French, Arabic with all six forms, Hebrew, and the default rule).

`intl::catalog` has 56 messages in English, German, French, Arabic and Hebrew. These are the app and place
names, the spoken role and state names, and the reader messages. A test checks that no catalog has a missing
entry.

The rest of what the desktop shows is found by its English text, in four tables:
- `intl::menus`: menus and the questions of Files;
- `intl::words`: the desktop's own words (Settings, Software, Task Manager, the print sheet, prompts, the sign-in
  screen, Find). The desktop's code says `tr("…")`, or `tf("… {} …", …)` with names and numbers in it. A test reads
  the desktop's source and fails if such a text is not in the tables;
- `intl::news`: notifications. The programs that know the news say it in English; the desktop finds the text and
  keeps the names, sizes and reasons in it. "Printed" never translates the name of the file;
- `intl::system`: what the kernel and the session layer say of the system (Settings > About and Status, backups,
  update server, why something was refused).

Programs are told the language with the look (`SURF_APPEARANCE`, ABI 1.43) and bring their own texts
([SDK.md](SDK.md#languages)). The apps that come with the system and those in `apps/` have them in the same five languages; a
test (`appkit/tests/words.rs`) reads their source and fails if a text they ask for is missing.

What is in none of them stays English, among them the Terminal's answers. In Arabic and Hebrew, Latin names, sizes and commands within a line are marked so that
they stay in one piece (`intl::words::fill`). Other tests check that every text has its place for each name, and that
the fonts have every letter. The translations were not checked by native speakers. `aurora-preview words <tag>`
draws all these windows in a language, to see that the words fit.

`locale <tag>` changes two things: the desktop language, and the system clock format. The kernel writes the bar
clock with `Locale::bar_clock`; the default is en-GB, as before. `locale` with no argument lists each locale
with a sample number and clock.

## Shaping, bidirectional text and fallback fonts

`gfx/src/text.rs` handles text in two ways:
- **Latin, Greek and Cyrillic** use the fontdue fast path, as before.
- **Hebrew, Arabic and the bidi controls** take the full path:
  1. Unicode bidi (`unicode-bidi`) orders the runs.
  2. Each run is split by font.
  3. Runs in fallback fonts are shaped with `rustybuzz`, a port of HarfBuzz. Shaping gives Arabic joining forms
     and ligatures.
  4. Right-to-left runs are laid out reversed, with mirrored brackets.

  The controls that turn text around by force (embeddings, overrides and isolates) are not followed: each shows as a
  box. With them a file could show under a name that is not its own. Direction marks (LRM, RLM) work.

Inter and JetBrains Mono come in two parts each, made by `scripts/gen-fonts.py`. The first (`-sub.ttf`, 19 KB) has what
Western European languages and the desktop's own texts need. The second (`-more.ttf`, 43 KB) has the letters of the rest of
Europe, Vietnamese, Greek and Cyrillic, and the Terminal's frames; it is unpacked when one of them is first shown, which
takes about 2 MiB for a face. Programs made with the SDK show the same characters, Arabic and Hebrew among them. What no font
has, such as Chinese, shows as a box.

desktopd loads two fallback fonts, subset copies of Noto Sans Arabic and Noto Sans Hebrew
(`assets/fonts/`, SIL Open Font License, see `NOTO-OFL.txt`).

Host tests in `gfx::text` cover:
- every word of the desktop, in each of its languages, has all its characters in the first fonts;
- other alphabets come from the second fonts, which are not unpacked before;
- Hebrew in right-to-left order;
- Arabic joining (shaped glyphs differ from isolated forms);
- mixed Latin and right-to-left lines;
- mirrored brackets;
- running with no fallback fonts;
- the text scale;
- a random-input fuzz.

The fuzz target `text` runs strings through the layout, wrapping and drawing.

The QEMU suite also takes an Arabic screenshot: with ar-EG, the shelf tooltip and the bar are in Arabic.

**Editing such text.** `Fonts::cells` says where each character of a line stands after all that. The text controls of the SDK
(`appkit/src/area.rs`, `Row`) and the name field in Files put the caret, clicks and marks there. A paragraph written from the right
begins at the right edge; Left goes on in it and Right goes back. A vowel sign goes with its letter, except that Backspace takes it alone.

**From the right.** In Arabic and Hebrew the whole desktop runs from the right: the bar, the shelf, menus, panels, questions, the sign-in
screen, the system's own windows and those of programs ([SDK.md](SDK.md)). It is one mirror (`Canvas::turn`, gfx/src/canvas.rs) for what
is drawn, and one for where the pointer is, what is drawn again and what the screen reader is told, so the layout code knows of one
direction only. Left and Right go the way they are seen to go. Not mirrored are letters and digits, app and file symbols, pictures and
the logo, the parts of a date and a time, the Terminal's text and the Player's picture and bar; and windows stay where they are on the
screen. `gfx/tests/turned.rs` presses everything over the windows on two desktops, one from each side, and compares what comes of it;
`gfx/tests/controls.rs` does it with every control of the system's windows.

**Limitations:**
- The Terminal shows every character in a column of its own, from the left.
- Lines are broken as if the letters did not join, so an Arabic line may end a little early.
- There are no fonts for Indic or CJK scripts.

## Keyboard layouts and dead keys

There are 27 layouts: English (US, UK, Dvorak, International), German, French, Spanish (Spain, Latin America), Italian,
Portuguese (Portugal, Brazil), Swiss (German, French), Belgian, Canadian, Swedish, Norwegian, Danish, Polish, Czech, Hungarian,
Turkish, Greek, Russian, Ukrainian, Arabic and Hebrew. `intl::layout` maps set-1 scancode positions to characters, alone, with
Shift and with AltGr. HID usages are mapped to set-1 positions, so USB and PS/2 keyboards share one table. The tables
(`intl/src/keytables.rs`) are made by `scripts/gen-layouts.py` from the X11 keyboard data (`xkeyboard-config`, see `intl/XKB-LICENSE.txt`);
with `--check` the script says whether they are what it makes.

**Several layouts.** A person can have up to four, with a layout that has the letters a to z among them, so that commands and
passwords can be typed: `keyboard he` means `he,us`. They are chosen in Settings > Region > Keyboard layout, where typing
finds one by its own or its English name, or with `keyboard <layout>...`. Super+Shift+Space (Help > Keyboard Shortcuts can
change it), `keyboard next` or a click on the sign on the bar goes to the next; the desktop shows its name for a moment and
the screen reader says it. The sign is on the sign-in screen too. The choice is kept per person. `configd` keeps the last one
as the setting `keyboard`, so the sign-in screen has it after a restart.

**Shortcuts** go by the letters of the layout in use. Where those are not a to z, they go by an English (US) keyboard:
Ctrl+C is Ctrl and the C key while Hebrew is typed.

**Caps Lock** makes letters capital, and Shift small ones again; digits and signs stay. The bar and the sign-in screen show
CAPS, and the sign-in screen says "Caps Lock is on." under the field. The light on the keyboard shows it too, on every
keyboard that is connected, whichever the key was pressed on.

On every layout with a third level the right Alt key is AltGr. A dead key composes with the next letter; before a space it
types its own sign, and before a letter it does not compose with, both.

The kernel (`kernel/src/keyboard.rs`) runs a single composer for PS/2 and USB. Host tests: `intl` (every table, `compose`
against Unicode's own compositions), `gfx/tests/keyboards.rs` (the signs, the list, what is kept). The QEMU suite types with
de (`say züé`: the Y/Z swap, the ü key and the acute dead key) and he (`keyboards` in `scripts/qemu-test.py`), with Caps Lock,
and goes to the next layout on the sign-in screen.

## Unicode input method

In the Terminal and in Find, Ctrl+U starts a Unicode entry:
1. Type up to six hex digits; a small panel shows "U+…".
2. Press Space or Enter to type the character. Backspace removes a digit; any other key cancels.

For example, Ctrl+U 2 0 A C Space types €. The log records the code point (`ime: U+20AC typed`), not the
surrounding text.

The keyboard layout is saved with the other preferences and comes back at sign-in.

**Not yet:** conversion input methods for CJK (candidate windows).
