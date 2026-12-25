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
- **Lock screen:** a sign-in dialog with the people list and the PIN field.
- **Bar:** the menu bar, with the clock as a status.
- **Shelf:** a toolbar of six buttons, each with its position.
- **Windows:** front window first. They contain:
  - Files: its list, with the selected item;
  - Terminal: its command line;
  - Settings: its tabs, plus the rows of the Appearance or Accessibility page;
  - a program's window: its controls, as the program describes them (below).
- **Overlays:** Find (search field and results), the permission and administrator prompts, and the current
  notification.

At most one element is focused. Each window marks its focused element; when nothing in a window is marked, the
front window itself carries the focus. A modal surface (the shelf in keyboard mode, Find, a prompt or the
switcher) takes the focus from windows.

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
    button "Terminal" [focused] (2/6)
  window "Terminal"
    textfield "Command line" = "0 characters"
```

## Screen reader

Turn the reader on in Settings > Accessibility or with `a11y reader on`. After every input and every shell
command, the desktop announces the focused element if it changed. The announcement is the element's name,
role, value, state and position, in the current locale's language. For example: "Settings, button, 4 of 6",
or in Arabic "الملفات, زر, ١ من ٦".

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
`speechd` writes its sound into a ring, and the kernel plays the ring on the HD Audio card. Announcements from
one step are said together, and of several about the same element only the last ("Command line, text field,
4 characters", not each count on the way); the next step cuts them short. While the Player plays, speech is
held off and what was queued is dropped (the Player has the card first). Without `speechd` the reader shows
captions only. The QEMU media boot turns the reader on and finds the announcement, bit for bit, in what the
emulated card played (the host makes the same sound with the same crate).

Not yet: voices for other languages, a speaking rate or voice setting, speech mixed over the Player's sound,
and braille.

## Keyboard operation

These parts work without a pointer:
- **Menus:** Super+F10 opens the first menu on the bar. Left and Right go to the next menu, Up, Down, Home and End to an
  item, a letter to the next item that begins with it; Enter or Space chooses, Escape closes. What cannot be used now is
  passed over. The screen reader reads each item with the keys that do the same. Help > Keyboard Shortcuts lists the
  desktop's keys, and Up and Down read them one by one.
- **The Terminal's text:** Shift+Up and Shift+Down select lines from the last one upwards, and the screen reader reads
  the line they come to. Ctrl+Shift+C copies, Escape lets go. Edit > Select All takes everything.
- **Shelf:** Super+F6 enters it. Then Tab, Shift+Tab, the arrow keys, Home and End move; Enter or Space opens;
  Escape leaves.
- **Windows:** Alt+Tab and Alt+Shift+Tab switch, Alt+F4 closes, Super+Up maximises or restores.
- **Find:** Super+Space opens it.
- **Edit:** Ctrl+E in Notes opens its document in the [Text Editor](TEXT-EDITOR.md).
- **Print:** Ctrl+P in Files (for the chosen file) and Notes. Up, Down, Home and End choose the printer, Enter
  prints, Escape closes; the screen reader reads each printer with its address.
- **Escape:** closes Settings, Notes and Files (in Files, the first Escape clears the selection).
- **Files:** Home and End jump to the first and last item, and what is chosen is scrolled into view. Page Up and Page
  Down scroll by a page.
- **Notes:** Home and End go to the first and last page, Page Up and Page Down by a page.
- **Magnifier:** Super+= zooms in, Super+- zooms out, Super+0 turns it off.
- **Settings:** Tab and Shift+Tab move between its pages.
  - Permissions: the arrow keys, Page Up and Page Down.
  - Appearance: Up and Down choose a row (mode, wallpaper or accent); Left and Right change it.
  - Accessibility: Up and Down choose a row; Left, Right, Space or Enter change it.

The QEMU `accessibility` suite does all of this with keys only, over USB and over PS/2.

## Settings

Settings > Accessibility, or `a11y` in the Terminal:

| Setting | Values | Effect |
| --- | --- | --- |
| Screen reader | on, off | Captions and `reader:` lines. |
| Text size | 100, 115, 130, 150, 200% | Every glyph is scaled (`Fonts::set_scale`). |
| High contrast | on, off | White on black, a yellow accent, no blur and no shadows. Programs are told to use dark mode. |
| Reduce motion | reduce, full | Turns animations off. |
| Language and formats | the six locales below | The same as `locale <tag>`. |
| Keyboard layout | us, gb, de, fr, dvorak | The same as `keyboard <layout>`. |

Each change goes through the shell, which saves it for the signed-in person in `~/.aura-prefs` (one
`key value` per line). The settings come back at sign-in. Another person starts from the defaults plus their
own saved choices. While a person's home is still locked (encrypted and not yet unlocked), a change applies
for the session but cannot be saved.

The Settings tab names and the Accessibility row labels come from the message catalogs, so they follow the
language.

**Text size limits.** Built-in windows keep their fixed layouts, so at 150% and 200% long labels can be clipped. Only the glyphs grow, not the rows and buttons around them.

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

`intl::catalog` has 29 messages in English, German, French, Arabic and Hebrew. These are the app and place
names, the spoken role and state names, and the reader messages. A test checks that no catalog has a missing
entry.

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

desktopd loads two fallback fonts, subset copies of Noto Sans Arabic and Noto Sans Hebrew
(`assets/fonts/`, SIL Open Font License, see `NOTO-OFL.txt`).

Host tests in `gfx::text` cover:
- Hebrew in right-to-left order;
- Arabic joining (shaped glyphs differ from isolated forms);
- mixed Latin and right-to-left lines;
- mirrored brackets;
- running with no fallback fonts;
- the text scale;
- a random-input fuzz.

The fuzz target `text` runs strings through the layout, wrapping and drawing.

The QEMU suite also takes an Arabic screenshot: with ar-EG, the shelf tooltip and the bar are in Arabic.

**Limitations:**
- The window layout is not mirrored for right-to-left locales; only text runs are reordered.
- There are no fonts for Indic or CJK scripts.

## Keyboard layouts and dead keys

`intl::layout` maps set-1 scancode positions to characters for us, gb, de, fr (AZERTY) and dvorak, including
Shift and AltGr levels. HID usages are mapped to set-1 positions, so USB and PS/2 keyboards share one table.

On every layout except us, the right Alt key is AltGr. Dead keys (acute, grave, circumflex, diaeresis and
tilde) compose with the next letter. A dead key followed by a letter it does not compose with types both
characters.

The kernel (`kernel/src/keyboard.rs`) runs a single composer for PS/2 and USB, and `keyboard <layout>` switches
the layout. The QEMU suite switches to de and types `say` followed by the y, [, = and e keys. The command line
must then read `say züé`, which checks the Y/Z swap, the ü key and the acute dead key.

## Unicode input method

In the Terminal and in Find, Ctrl+U starts a Unicode entry:
1. Type up to six hex digits; a small panel shows "U+…".
2. Press Space or Enter to type the character. Backspace removes a digit; any other key cancels.

For example, Ctrl+U 2 0 A C Space types €. The log records the code point (`ime: U+20AC typed`), not the
surrounding text.

The keyboard layout is saved with the other preferences and comes back at sign-in.

**Not yet:** conversion input methods for CJK (candidate windows).
