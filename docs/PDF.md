# PDF Viewer

Shows PDF documents. It comes with the system, sealed under `/System/Applications/PDF Viewer.app`, and is an app like any other: written
with the [SDK](SDK.md#pdf-documents) (`userland/sdk/src/bin/pdfview.rs`), in ring 3, asking for `files.read` the first time it reads a file.

## Starting it

- Open a document in Files or Find, or with `open <file>` in the Terminal.
- Open the app from `/System/Applications`, or by its name in Find, and choose a file with Ctrl+O.
- `run pdfview [file]` in the Terminal.
- Drop a file from Files on its window.

An app somebody installed that says it opens `.pdf` files comes before it.

## Keys

| Key | Does |
|---|---|
| Right, Left | The next and the previous page. When a page is wider than the window: move in it |
| Down, Up, Page Down, Page Up, Space, the wheel | Move on, move back |
| Home, End | The beginning, the end |
| +, - | Larger, smaller: 10 to 600 percent, 100 being the size on paper |
| 0, 1, 2 | As wide as the window, full size, the whole page |
| Ctrl+F, / | Find. Enter or Ctrl+G goes to the next place, Ctrl+D to the one before; large and small letters are the same |
| Ctrl+C, Ctrl+A | Copy what is selected; select the page |
| C | The table of contents, at the left, if the document has one |
| T | The page as text, for reading it with the keyboard or the screen reader |
| Ctrl+L | To the page whose number is typed |
| Backspace | Back to where a link or the contents was followed |
| Ctrl+O, Ctrl+P, Ctrl+W | Open, Print, Close |

The menus on the bar at the top of the screen and the buttons have the same. The number at the bottom is the page; type
another one there to go to it.

With the mouse: dragging selects text, two clicks take a word. A link to a page goes there. A web address is only shown, and can be
copied: there is no browser to open it.

A document with a password asks for it. The password shows as dots, goes to the reader only and is kept nowhere.

If another program changes the file while it is open, it is read again and stays at the same page.

## What it reads

| | |
|---|---|
| Documents | PDF 1.0 to 2.0, up to 64 MiB; damaged ones as far as they can be repaired; locked ones (RC4 and AES), with the password or without one if none is needed |
| Pages | Text, lines, areas, pictures (JPEG, JPEG 2000, JBIG2, fax and the uncompressed kinds), patterns, shadings, transparency, layers |
| Fonts | All that a document brings (TrueType, OpenType, Type 1, CFF, Type 3), and the 14 it may leave out |
| Colours | Grey, RGB, CMYK, Lab, separations and colour profiles, all shown in the screen's sRGB |
| Not | Filling in forms (what is in them is shown), notes, signatures (they are not checked), films, scripts (never run) |

Text in Chinese, Japanese or Korean shows if the document brings its fonts, as nearly all do; otherwise those letters are missing.

## Printing

Print opens the system's [print sheet](DRIVERS.md) for the file. A printer that takes PDF gets the file itself. For one that only takes pages
as pictures, they are drawn on this computer, at the printer's own fineness: a page as large as the paper in full size, a larger
one made to fit, a lying one turned. Pages, copies and both sides are chosen as for any document. One with a password can be printed only
by a printer that reads PDF itself and asks for it. A document may have 512 MiB if the printer reads PDF itself, and 64 MiB if its pages are drawn here.

## Where documents are read

PDF is a large format, and a document may have been made to attack whoever reads it. So neither the viewer nor the printer service reads one:
each open document has a `pdfd` process of its own, which may use the console, memory and messages, and nothing else. It has no
files, no network, no devices, no windows, and does not know what the document is called or whose it is. The viewer gives it the bytes and gets
pixels, letters, links and entries, whose numbers it checks. If a document ends its `pdfd`, or keeps it busy for more than a
minute, the viewer says so and goes on. When the window closes, `pdfd` ends. The reasons, and what is adopted from others, are in
[ADR 0014](adr/0014-pdf-documents.md).

The logs have numbers only: pages, sizes, times. Never a name, a word of the document or a password.

## Limits

| | |
|---|---|
| Documents open at a time | Two in one program, six for one person, eight in all; fewer on computers with less than 4 GB of memory |
| Memory of one `pdfd` | An eighth of the computer's, 96 to 256 MiB, taken as it is needed |
| Letters of one page that can be selected and found | 100,000 |
| Entries of the table of contents, links of one page | 5,000 and 2,000 |

## How it is tested

- `cargo test -p aurora-pdf -p aurora-pdf-view`: drawing, colour profiles, text, contents; laying out, scrolling, selecting.
- The fuzz target `pdf` draws whatever it is given and reads its words.
- QEMU suite `display` (`pdf_viewer`): opens, turns pages, follows links, finds, copies, unlocks. Suite `print`: pages on paper. Both use documents
  that `scripts/testpdf.py` writes. `abiconf` checks the system call.
