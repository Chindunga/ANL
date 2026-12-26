# The Text Editor

Opens, changes and saves plain text files. It comes with the system, sealed under
`/System/Applications/Text Editor.app`, and is an app like any other: written with the [SDK](SDK.md)
(`userland/sdk/src/bin/edit.rs`), in ring 3, asking for `files.read` and `files.write` the first time it needs them.

## Starting it

- Open it from `/System/Applications` in Files, or by its name in Find.
- Edit in the title bar of Notes, or Ctrl+E, opens the document shown there. Notes shows what is saved a moment later.
- `run edit [file]` in the Terminal. A name without a folder is looked for in the current one. A file that is not there
  yet is made by the first Save.
- Drop a file from Files on its window.

## Keys

| Key | Does |
|---|---|
| Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+W | New, Open, Save, Close |
| Ctrl+P | Print: the system's [print sheet](DRIVERS.md) for the file. Unsaved changes are saved first, if you say so |
| Ctrl+Z, Ctrl+Y | Undo, Redo: a word typed is one step |
| Ctrl+X, Ctrl+C, Ctrl+V, Ctrl+A | Cut, Copy, Paste, Select all |
| Ctrl+F, Ctrl+G | Find, Find again. In the find bar: Enter for the next, Escape to close it. Small and capital letters are the same |
| Ctrl+H | Find and replace. In the lower field Enter replaces what is marked and goes to the next; Replace all is one step to undo |
| Tab | A tab, to a stop every four characters. Shift+Tab leaves the text for the other controls |

The menus, on the bar at the top of the screen while the editor is in front, have all of them, and Save as and Go back to saved. With the mouse, dragging selects; a second press in the
same place takes the word and a third the line.

## What it promises

- **Nothing unsaved is lost.** What was typed is written to the editor's own folder
  (`~/Library/Application Support/edit`) two seconds after the last change and when the window closes, so it survives a
  crash and closing without saving. It comes back when the file is opened again, as a change: Undo shows what was saved. There
  is one such draft for each file, and one for a text without a file.
- **A file comes back as it was.** Files that are not UTF-8 text, hold a zero byte or are larger than 1 MiB are not opened, so that they
  cannot be saved damaged. Lines ended the Windows way and a byte order mark are kept.
- **Other programs' changes show, and are not overwritten unasked.** When another program changes the file, the window takes the new text
  if nothing in it is unsaved, as one step that Undo takes back. Otherwise it asks, without taking the keys from what you type. If you keep
  yours, Save asks once more. Before saving it always compares the file with what it read.
- **It goes along with the file.** A file that gets another name in its folder is followed. If it is deleted, or moved to another folder, the window
  keeps the text and says so; Save makes the file again.
- **A file is saved whole or not at all** (`CALL_CLOSE`).
- **Nothing of the text is logged,** nor what is searched for: the log has counts.

## Limits

It has one window for one file; opening another keeps the changes of the first as its draft. The clipboard takes 16 KiB. Finding is
plain text, without patterns; there are no line numbers, and one font.

What it knows about documents (how bytes become text and back, drafts, places) is in the `textedit` crate, with
host tests. The QEMU `display` suite drives the app as a person would (`text_editor` in `scripts/qemu-test.py`).
