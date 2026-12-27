# 0013. Sound is mixed by a daemon of its own, in memory it shares with programs and the card

Status: Accepted
Date: 2026-12-26 (see [DRIVERS.md](../DRIVERS.md#hd-audio-sound-ring-3))

## Context
One program could play at a time. The Player's decoder put its sound into a ring of its own, and the kernel's main loop copied
it page by page into the sound driver's. `speechd` used the same card when the Player did not: the screen reader was silent
while the Player was open, also when it was paused. Copying belonged neither to the kernel nor to its main loop, which had to
come round in time whatever else it had to do.

## Decision
- **`soundd`** (account 912, started by initd) mixes what programs play. It may write to the console, use memory and
  messages, and nothing else.
- **A stream** is a shared-memory object of 129 pages: a page of numbers and a ring of 2.7 s, 48 kHz 16-bit stereo. The program
  that plays writes into it, `soundd` reads. The kernel makes it (call `sound`) and allows `soundd` to map it too; nobody
  else can.
- **The card's ring** is lent: the pages of the driver's memory that hold the ring and the controller's own position are
  mapped into `soundd`. So no sound goes through the kernel. It keeps what needs a right to the device: start, stop, volume, the
  controller's power.
- **Mix ahead, and again if something changes.** All there is goes into the card's ring at once, up to 2.7 s, so a
  `soundd` that comes late is not heard. When a stream starts, stops, or gets quieter, what the card has not reached yet is mixed
  anew. It is heard 50 ms later at most (`mixer/`, host-tested).
- **Speech first.** While the screen reader speaks, the others are 12 dB quieter and go on.
- **State instead of events.** `soundd` asks what there is (`State`) whenever it is woken; nothing is lost if it was away. A
  `soundd` that starts anew goes on where the streams are.
- **One stream alone is played bit for bit.** No gain, no conversion, no dither.

## Alternatives
- **Mixing in the kernel.** Less to share, but the kernel would read numbers and sound from programs with no right to, for no reason
  other than habit; and see "Move everything that can run outside the kernel".
- **Mixing in the driver.** The driver's process has the device. What programs write should not reach it.
- **Small periods,** as in other systems: mix 10 ms at a time, just before they are due. It takes a thread that is never late.
  This system's busiest moments (drawing under emulation) are longer than that.
- **A socket per stream.** Every piece of sound would be copied twice by the kernel.

## Consequences
- The Player's clock comes from `soundd`: every 20 ms how many frames were heard and when; the decoder counts on from there.
- A stream has a place of its own for the screen reader and one for the Player, so other programs cannot keep them silent.
  Other programs have six places, and two each at most.
- What the programs of a person play who is not at the screen is not heard. It stands still and goes on when they are back.
- The card runs on for a second after the last sound, then it stops, and can be suspended.
- A program can fill its ring with anything, and lie about what it wrote. It hears that itself; other streams do not.

## Revisit when
Sound has to come out within a few milliseconds (instruments, games), cards need another rate or more channels, or there is
more than one card.
