# Pictures

Shows PNG, JPEG and BMP files, one after the other in their folder. It comes with the system, sealed under
`/System/Applications/Pictures.app`, and is an app like any other: written with the [SDK](SDK.md)
(`userland/sdk/src/bin/pictures.rs`), in ring 3, asking for `files.read` the first time it reads a file.

## Starting it

- Open a picture in Files or Find, or with `open <file>` in the Terminal. [Screenshots](GRAPHICS.md#screenshots) are in the
  folder Pictures of your home.
- Open the app from `/System/Applications`, or by its name in Find, and choose a file with Ctrl+O.
- `run pictures [file]` in the Terminal.
- Drop a file from Files on its window.

## Keys

| Key | Does |
|---|---|
| Right, Left | The next and the previous picture of the folder, while all of this one is to be seen. When it is larger than the window: move in it, as Up and Down do |
| Page Down, Page Up | The next and the previous one, always |
| +, - | Larger, smaller: 5, 10, 25, 50, 75, 100, 200, 400 and 800 percent. Smaller than what fits is not offered |
| 0, 1 | As large as fits, and full size: one pixel of the picture for one of the screen |
| R, L | Turn right, turn left. Only what is seen turns; the file is never changed |
| Ctrl+O, Ctrl+P, Ctrl+W | Open, Print, Close |

The menus on the bar at the top of the screen and the buttons at the bottom have the same. With the mouse, dragging moves a picture that is larger than the window, and
the wheel makes it larger and smaller. The line at the bottom says how large the picture is, its format, the size it is shown in and which
one of the folder it is. The screen reader is told the name and the size.

New pictures in the folder, and ones that go, count at once, on other disks too. If the one on the screen is changed it is read again; if it is deleted
the next one shows; if it gets another name the window goes along.

## What it reads

| Format | Read | Not read |
|---|---|---|
| PNG | All kinds: grey, colours, a list of colours, 1 to 16 bits, transparent, interlaced | Moving ones show their first picture |
| JPEG | Baseline and progressive; grey, YCbCr, RGB, CMYK and YCCK, any sampling. Turned as the camera says (Exif) | Arithmetic coding, lossless, 12 bits |
| BMP | 1, 4, 8, 16, 24 and 32 bits | Packed ones (RLE), headers before Windows 3 |

What is transparent shows the window's own colour. Colour profiles and gamma are not looked at.

## Printing

Print in the File menu opens the system's [print sheet](DRIVERS.md) for the file. The printer gets the file itself if it takes its kind,
otherwise one page that is drawn from it: all of the picture, as the camera held it, turned if it is larger on the paper that way. How it is turned or
how large it is shown in the window does not count. A damaged picture is not printed.

## A quick look

The space bar in Files shows the picture that is chosen without opening it; the arrow keys go on to the next one, Enter opens it here. It
works for the same kinds of file, up to 32 MiB, and needs no permission, as no program gets the file: the system has it decoded for the desktop alone,
in the way described below for the wallpaper.

With View > Everything as Cards in Files every picture in the folder shows itself, small, in the same way. A picture that is marked as not public
has a plain icon there.

## A picture as the wallpaper

Right-click a picture in Files and choose Use as Wallpaper, or press the place "Your picture" in Settings > Appearance, which leads to
the folder Pictures. The middle of the picture covers the screen. It is the wallpaper again each time you sign in, and the place in
Settings brings it back after another wallpaper was chosen. It is read from where it is, so it has to stay there: on a disk that is not
connected it cannot be shown, which is said, and the first of the system's own wallpapers shows.

The picture is only yours. The sign-in screen has the system's wallpaper, and another person who signs in has their own choice. A file
marked [internal or higher](SECURITY-BASELINE.md) cannot be a wallpaper, as whoever is near sees it.

Neither the kernel nor the desktop reads the file. The kernel gives the parts that are asked for to a `mediad` of its own, which may use the
console, memory and messages only ([Kernel](KERNEL.md#the-media-decoder-process)). `mediad` decodes it with the same crate and gives back
nothing but pixels in the size of the screen. A file has at most 32 MiB. On a second display the picture is scaled from the first one's.

## Large pictures

An app may map 16 MiB, and a photo of 12 megapixels has 36 MiB of pixels. So the picture is never in memory as a whole: the
decoder (the `pictures` crate, `no_std`, without `unsafe`) reads the file as it goes and keeps only what the window shows, in the
size it shows it. What is seen smaller is the exact mean of the pixels it stands for. At full size only the part in the window is kept,
and some around it, so that moving in it is quick. A JPEG that is shown much smaller is decoded at an eighth, a quarter or half of its size.

What it takes depends on the window, not on the file. The one exception is a progressive JPEG, whose coefficients are needed until the last scan: they are
kept only for the part and the size that is shown, and there is a limit. A picture for which there is not enough memory says so. Sides can
have up to 100,000 pixels.

It reads for 25 ms at a time, so keys and clicks count meanwhile, and going on to the next picture does not wait for this one.

## Damaged and hostile files

A file that breaks off or has wrong data in the middle shows what could be read, and the line at the bottom says "damaged". A picture is
decoded in the app's own process, with no more rights than to read files: it has no network, and cannot write. The decoder is checked by
host tests, against pictures decoded by libjpeg and with each byte of a file damaged in turn, and by the fuzz target `picture`.

The log has sizes and times, never a name.

## Limits

One window shows one picture. Nothing can be changed or saved; there is no GIF, WebP, TIFF or HEIC.
