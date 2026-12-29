#!/usr/bin/env python3
"""PDF documents for the test suites, written with nothing but Python (the reader in `pdf/` is checked against them, so they
come from somewhere else).

    testpdf.py <folder>     writes test.pdf, locked.pdf (its password is "sesame") and torn.pdf there

The document has 12 pages, A4 but for the second one, which lies (A5). In points from the upper left corner:
  1   the heading, a red box at 100,200 to 300,300, a link to page 3 at 100,400 to 300,430, a web link at 100,450 to 300,480
  2   its left half is blue, its right half green
  3   thirty lines "Row n of the table"; "Needle" stands in lines 7 and 21
  4-  "Page n" in large letters; "needle" once more on page 9
Its table of contents: Opening (page 1), Tables (page 3) with Rows below it (page 3, 200 points down), The end (page 12).
"""
import hashlib, random, sys, zlib

A4, A5 = (595, 842), (595, 420)
PAD = bytes.fromhex("28BF4E5E4E758A4164004E56FFFA01082E2E00B6D0683E802F0CA9FE6453697A")


def rc4(key, data):
    s, j, out = list(range(256)), 0, bytearray()
    for i in range(256): j = (j + s[i] + key[i % len(key)]) & 255; s[i], s[j] = s[j], s[i]
    i = j = 0
    for b in data: i = (i + 1) & 255; j = (j + s[i]) & 255; s[i], s[j] = s[j], s[i]; out.append(b ^ s[(s[i] + s[j]) & 255])
    return bytes(out)


def pages():
    """The size of each page, what is drawn on it, and its links: (left, top, right, bottom, page or address)."""
    def text(h, size, x, y, t): return f"BT /F1 {size} Tf {x} {h - y} Td ({t}) Tj ET\n"
    def box(h, x0, y0, x1, y1, colour): return f"{colour} rg {x0} {h - y1} {x1 - x0} {y1 - y0} re f 0 g\n"
    h = A4[1]
    yield A4, text(h, 28, 100, 120, "Aurora test document") + box(h, 100, 200, 300, 300, "1 0 0") + text(h, 14, 100, 420, "To the table") + text(h, 14, 100, 470, "To the web"), \
        [(100, 400, 300, 430, 2), (100, 450, 300, 480, "https://example.org/aurora")]
    w, h = A5
    yield A5, box(h, 0, 0, w / 2, h, "0 0 1") + box(h, w / 2, 0, w, h, "0 0.5 0"), []
    h = A4[1]
    yield A4, "".join(text(h, 12, 72, 80 + 24 * n, ("Needle: r" if n in (7, 21) else "R") + f"ow {n} of the table") for n in range(1, 31)), []
    for n in range(4, 13): yield A4, text(h, 60, 150, 400, f"Page {n}") + (text(h, 12, 150, 500, "One more needle") if n == 9 else ""), []


def document(password=None, ballast=0):
    """The whole file; with a password, locked the old way (RC4, 40 bits). `ballast`: so many bytes more, which nothing shows."""
    obj, all_pages = {}, list(pages())
    n = len(all_pages)
    page = lambda i: 10 + 3 * i
    obj[1] = b"<</Type/Catalog/Pages 2 0 R/Outlines 5 0 R>>"
    obj[2] = ("<</Type/Pages/Count %d/Kids[%s]>>" % (n, " ".join(f"{page(i)} 0 R" for i in range(n)))).encode()
    obj[3] = b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>"
    obj[4] = {"Title": b"Aurora test document"}
    obj[5] = b"<</Type/Outlines/First 6 0 R/Last 9 0 R/Count 4>>"
    at = lambda i, down: f"/Dest[{page(i)} 0 R/XYZ 0 {all_pages[i][0][1] - down} 0]"
    obj[6] = {"Title": b"Opening", "": "/Parent 5 0 R/Next 7 0 R" + at(0, 0)}
    obj[7] = {"Title": b"Tables", "": "/Parent 5 0 R/Prev 6 0 R/Next 9 0 R/First 8 0 R/Last 8 0 R/Count 1" + at(2, 0)}
    obj[8] = {"Title": b"Rows", "": "/Parent 7 0 R" + at(2, 200)}
    obj[9] = {"Title": b"The end", "": "/Parent 5 0 R/Prev 7 0 R" + at(n - 1, 0)}
    more = page(n)
    for i, ((w, h), what, links) in enumerate(all_pages):
        refs = []
        for x0, y0, x1, y1, to in links:
            d = {"": f"/Type/Annot/Subtype/Link/Border[0 0 0]/Rect[{x0} {h - y1} {x1} {h - y0}]" + (at(to, 0) if isinstance(to, int) else "/A<</S/URI/URI(@)>>")}
            obj[more] = d if isinstance(to, int) else {**d, "@": to.encode()}
            refs.append(f"{more} 0 R"); more += 1
        obj[page(i)] = f"<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]/Resources<</Font<</F1 3 0 R>>>>/Contents {page(i) + 1} 0 R/Annots[{' '.join(refs)}]>>".encode()
        obj[page(i) + 1] = ("stream", zlib.compress(what.encode()))
    ident, key, lock = hashlib.md5(b"aurora").digest(), None, b""
    if password is not None:
        user = (password.encode() + PAD)[:32]
        owner = rc4(hashlib.md5(user).digest()[:5], user)
        key = hashlib.md5(user + owner + (-4 & 0xFFFFFFFF).to_bytes(4, "little") + ident).digest()[:5]
        lock = b"/Encrypt %d 0 R" % more
        obj[more] = b"<</Filter/Standard/V 1/R 2/P -4/O<%s>/U<%s>>>" % (owner.hex().encode(), rc4(key, PAD).hex().encode())
    if ballast: obj[more + 1] = ("stream", zlib.compress(random.Random(7).randbytes(ballast), 0))
    def hide(i, b): return b if key is None else rc4(hashlib.md5(key + i.to_bytes(3, "little") + b"\0\0").digest()[:10], b)
    out, places = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n"), {}
    for i, o in sorted(obj.items()):
        places[i] = len(out)
        if isinstance(o, tuple): body = b"<</Filter/FlateDecode/Length %d>>stream\n" % len(o[1]) + hide(i, o[1]) + b"\nendstream"
        elif isinstance(o, dict):
            rest = o.get("", "").encode()
            if "@" in o: rest = rest.replace(b"(@)", b"<" + hide(i, o["@"]).hex().encode() + b">")
            body = b"<<" + (b"/Title<" + hide(i, o["Title"]).hex().encode() + b">" if "Title" in o else b"") + rest + b">>"
        else: body = o
        out += b"%d 0 obj\n" % i + body + b"\nendobj\n"
    start, size = len(out), max(obj) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for i in range(1, size): out += b"%010d 00000 n \n" % places[i] if i in places else b"0000000000 65535 f \n"
    out += b"trailer\n<</Size %d/Root 1 0 R/Info 4 0 R/ID[<%s><%s>]" % (size, ident.hex().encode(), ident.hex().encode()) + lock + b">>\nstartxref\n%d\n%%%%EOF\n" % start
    return bytes(out)


def files():
    """Name and bytes of each."""
    whole = document()
    return {"test.pdf": whole, "locked.pdf": document("sesame"), "torn.pdf": whole[:900]}


if __name__ == "__main__":
    for name, body in files().items():
        with open(sys.argv[1].rstrip("/") + "/" + name, "wb") as f: f.write(body)
