# 0014. PDF documents are read in a process of their own for each document, by adopted code that draws with ours

Status: Accepted
Date: 2026-12-28 (see [PDF.md](../PDF.md))

## Context
PDF files could be kept and sent to a printer that reads PDF, and nothing else. Reading them means fonts, seven kinds of compression,
encryption, colour profiles and a drawing model with transparency: more than ten thousand lines that take whatever a stranger wrote. PDF readers
have been attacked that way for as long as there have been any. Two programs need it here: a viewer, and the printer service, for printers
that only take pages as pictures.

## Decision
- **One `pdfd` for each open document** (account 913), with a system-call filter that leaves the console, memory and messages. It gets the
  bytes of the document and gives back pixels, letters, links and entries. It is not told a name or whose document it is.
- **A system call makes it**, `helper_open(HELPER_PDF)`: the kernel starts the worker and gives the program a channel to it and memory that only
  these two can map. After that the kernel has no part in it, except that it ends the worker when its program is gone, and limits how many there
  are.
- **The program asks, one question at a time** (`abi/pdfipc.rs`): this part of that page, so large; its letters; where a word is. The program can take
  a question back. It never waits: the answer wakes it like any other event.
- **What reads PDF is adopted**: `hayro-syntax` as it is, and ports of `hayro-interpret`, `hayro-font` and `hayro-cmap` that need no standard library
  (`pdf/vendor/`, each with an `UPSTREAM.md`). They are written in Rust (one line of `unsafe` in all four), small, and do the whole format.
- **What draws is ours** (`pdf/src/`): areas by exact coverage, eight bits a colour, only the part that is asked for. So are colour profiles, text in reading
  order, links and the table of contents.
- **Viewing is ours as well** (`pdf/view`): laying pages out, scrolling, what has to be drawn, selecting. It is host-tested and knows nothing of the
  format.

## Alternatives
- **Reading it in the viewer.** It is in ring 3 and has a sandbox as well. But it holds the permission to read files, has a window, the clipboard and
  whatever the person typed; and `printd` would have to do it a second time, with all other jobs in its memory.
- **One reader for all documents,** as a service under initd. A document could then reach the others, and one that keeps it busy would stop them. `mediad` is
  one for each film for the same reason.
- **`hayro`'s own drawing** (`vello_cpu`). Good and fast with many threads and wide registers; here it needs the standard library, and more
  memory than a worker may have for a page at 600 dots an inch.
- **pdfium or MuPDF.** More complete. Large C and C++ code, which nothing else in the system is, and in MuPDF's case a license that does not fit.
- **Writing the reader ourselves.** Years of other people's broken documents have gone into the ones there are.

## Consequences
- A viewer window costs a process: 4 MiB of program, the document, and what its pages need.
- Pages are drawn on one processor. An A4 page of text takes some tens of milliseconds; a complicated one is drawn from top to bottom as it is ready.
- A person can have six documents open, a program two.
- Documents are not changed: no forms, no notes.
- New versions of the adopted crates are taken over by hand. What was changed is written down for that.

## Revisit when
Documents have to be filled in or written, a page has to be drawn on several processors, or upstream builds without the standard library by
itself.
