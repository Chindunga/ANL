# 0015. A program reaches the GPU through a worker of its own, and the worker through the display driver's messages

Status: Accepted
Date: 2026-12-29 (see [AGX.md](../AGX.md), "Programs compute on the GPU")

## Context
AGX can make a Vulkan device compute (Venus: the calls are written into a stream, a virtual machine's host makes them), and the display driver holds
the virtio-gpu through which such a stream has to go. What is missing is the way between a program and that. A program may be hostile; the shaders it
brings are programs for another processor; and a GPU can hang. On most machines there is no Vulkan at all, and a program should not have
to know.

## Decision
- **One `gpud` for each program that asks** (account 914; console, memory and messages only), opened with `helper_open(HELPER_GPU)` like the reader of
  a PDF document. It checks the shaders, holds what the program made under numbers, and has limits: 48 MiB of buffers, 256 things, two workers a program,
  four a person.
- **The program does not see where the work is done.** The worker has a Vulkan device of its own if there is a place on one, and AGX's interpreter
  otherwise. Both take the same shaders, refuse the same ones, and leave the same results.
- **Messages go through the display driver, data does not.** Each worker has a *box* in the driver's DMA memory for one message at a time, and a *window*: 64 MiB
  of the device's own memory, in which the buffers are that both the worker and the GPU see. No other process can map either. The driver reads neither
  messages nor data; it checks what is asked of it, and gives every context and resource its number.
- **The kernel gives out the places** (four), and nothing else: it checks that the window is a prefetchable BAR of the device it granted, gives box and window to
  the worker alone, and takes a place back only when the worker has ended, nobody has them mapped any more, and the driver has ended the context.
- **The screen comes first.** The display's commands have descriptors of their own and wait for no worker. A context that never answers keeps one
  message's descriptors until the device is reset, and nothing else.
- **What is lost is lost.** When a shader does not end within 5 s, the driver ends, or the device is reset, the worker says so and ends, and with it its context
  on the host. The program starts another worker.

## Alternatives
- **The worker's messages copied by the kernel,** or by the driver out of the program's memory. One copy more for each, and the largest things, the buffers,
  would be copied as well.
- **One service for all programs.** Fewer processes; but a shader that breaks the checker would be in the process that holds everybody's buffers, and one that
  hangs would hold up the others. The host keeps a process for each context for the same reason.
- **The driver as that service.** It holds the screen, and what the screen shows.
- **Mesa's Venus driver and a Vulkan loader in each program.** The whole of Vulkan at once, with some hundred thousand lines of C in every program that draws, and
  the messages of a hostile program would go to the host unchecked. It stays possible: the way to the host would be the same.

## Consequences
- A program that computes costs a process and 64 to 128 MiB of address space for its heap, filled as it is used.
- The host sees only calls that `gfx/src/agx/venus/call.rs` can write, with shaders that passed AGX's checks, whatever a program sends.
- A worker that is taken over can write any message into its own context. That is the host's to withstand, as with every guest.
- Shaders outside AGX's subset are refused even where the device could run them.

## Revisit when
Programs draw with the GPU (pictures then have to reach the desktop without a copy), or a native driver for a real GPU takes messages in another form.
