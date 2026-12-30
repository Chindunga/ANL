# IPC contract

This is the canonical contract for inter-process communication on AuroraOS (roadmap 10.2). It covers what a
program can rely on: the primitives, their limits, what happens when a queue is full or a budget is spent,
timeouts and cancellation, handle transfer, and what a process sees when its peer ends. The system calls
themselves are listed in [SYSCALLS.md](SYSCALLS.md). The constants are in `abi/syscall.rs`.

Where this document and the code disagree, the code is wrong or this document is stale. Either way it is a
bug.

## 1. Primitives

| Primitive | Calls | Unit | Direction | Since |
|---|---|---|---|---|
| Mailbox | `msg_send`, `msg_recv` | message of 1 to `MSG_MAX` (120) bytes, stamped with the sender's pid | to one process | ABI 1.0 (timeout 1.2) |
| Channel | `chan_create`, `chan_write`, `chan_read`, `chan_wait`, `handle_close` | message of 0 to `CHAN_MSG_MAX` (4096) bytes plus up to `CHAN_HANDLES_MAX` (4) handles | both ways | ABI 1.6 |
| Pipe | `pipe_create`, then `chan_write`, `chan_read`, `chan_wait` | bytes | one way | ABI 1.7 |
| Local socket | `sock_listen`, `sock_connect`, `sock_accept` | a byte stream both ways, per connection | both ways | ABI 1.7 |
| Shared memory | `shm_open`, `mmap_shm`, `shm_unlink` | pages; no ordering or wake-up of its own | both ways | ABI 1.4 |

Rules for all of them:

- **Who may talk to whom.** A mailbox message goes to a process of the same user; the admin may message
  anyone. Pid 0 is the kernel's doorbell, for services the kernel started and drivers. A channel, pipe or connection is
  reached only through a handle. Handles are held per process group (a process and its threads). A local
  socket name is reachable by the listener's user and the admin, or by everyone with `SOCK_PUBLIC`.
- **Order.** Each queue is first in, first out. Messages on one channel direction arrive in the order they
  were written. Bytes in a stream arrive in order. Nothing is promised between two different queues.
- **Atomicity.** A message is delivered whole or not at all. Its handles move with it: every handle or none.
  A stream write may take fewer bytes than offered (it returns how many); the rest is the caller's to retry.
- **Never blocking on write.** `chan_write`, `msg_send` and `sock_connect` never block. A full queue or a spent
  budget answers `Again` at once (section 3). Only `chan_wait` and `msg_recv` with a timeout block.

## 2. Limits

| Limit | Value | When reached |
|---|---|---|
| `MSG_MAX`, mailbox message | 120 bytes | `MsgSize` |
| `MSG_DEPTH`, mailbox queue | 4 messages | `Again` |
| `CHAN_MSG_MAX`, channel message | 4096 bytes | `MsgSize`; a stream write takes at most this per call |
| `CHAN_HANDLES_MAX`, handles per message | 4 | `MsgSize` |
| `CHAN_DEPTH`, messages queued per channel direction | 16 | `Again` |
| Bytes queued per channel direction or pipe | 64 KiB | `Again` (a stream write takes what fits) |
| `HANDLES_MAX`, handles per process group | 64 | `NoMem` (create, accept, or a read that brings handles) |
| `CHANNELS_MAX`, channels in the system | 256 | `NoMem` (after collecting unreachable channels) |
| Channels per account (uid 1000 and up) | 128 | `NoMem` (risk R-17) |
| `IPC_USER_BYTES`, bytes one account may have queued | 4 MiB | `Again` (ABI 1.18) |
| `IPC_BYTES_MAX`, bytes queued in the whole system | 16 MiB | `Again` (ABI 1.18) |
| `IPC_MSG_COST`, what a message costs beyond its bytes | 64 bytes | counted in the two budgets above |
| Listener backlog | 8 connections | `Again` for the connector |
| Local socket name | 64 bytes | `Inval`; `Exist` if taken |
| `chan_wait` set | 8 handles (plus `WAIT_MAILBOX`) | `Inval` |

The kernel's own heap is 128 MiB. The limits above keep IPC below 16 MiB of it, however many processes
write.

## 3. Backpressure and quotas

- **Who pays.** Bytes waiting in a queue are charged to the user who wrote them, until they are read or
  dropped. A message costs its length plus `IPC_MSG_COST`. Kernel notices (async I/O completions, service
  notices) are charged to the system.
- **The budgets.** An account (uid 1000 and up) may have `IPC_USER_BYTES` queued. Everyone together may have
  `IPC_BYTES_MAX`. The admin and the services are held only by the system budget.
- **Past a budget.** The write answers `Again`, the same answer as a full queue, so a program handles both the
  same way: wait (`chan_wait` on its own end tells when a pipe has room) and try again. A stream write takes as
  many bytes as the budget allows.
- **Paying back.** Reading a message or bytes pays its writer back at once. So does closing an end, which drops
  what was queued towards it, and the end of a process, which closes its ends.
- **Seeing it.** `ipc` shows the channels, the bytes queued against the budget, the peak, the writes refused,
  the users holding the most, and how many handles have moved.

A slow reader therefore holds at most what its writers' budgets allow, and one account cannot fill the
kernel through IPC.

## 4. Timeouts and cancellation

- **Timeouts.**
  - `chan_wait(handles, ms)` returns the index of the first ready handle, or `Again` when `ms` pass. `ms` 0
    polls; `MSG_FOREVER` waits without a deadline.
  - `msg_recv` with a timeout (ABI 1.2) works the same way.
  - A deadline is never cut short. It may run up to one scheduler tick (10 ms) late.
- **Cancellation by a signal.** A handled signal (one with a handler) ends a blocked `chan_wait`, `msg_recv`,
  `sleep`, futex wait or `wait` with `Intr`. The handler runs first. Nothing is consumed: a message that
  arrived at the same moment is still queued. An ignored or blocked signal does not end the wait.
- **Cancellation by ending.** A process ended while blocked (`end`, a fatal signal, out of memory) leaves its
  call unfinished. Its handles are closed as described in section 6.
- **No half-done writes.** A write never blocks, so there is nothing to cancel. Either it happened (`Ok`) or
  nothing changed (an error).

## 5. Handle transfer

- **Sending.** `chan_write(end, data, handles)` checks every handle in the list first. Each must be valid,
  listed once, and not the end being written. It also checks the message size, the queue and the budget. If
  any check fails, the write fails and every handle stays with the sender.
- **Delivery.** If the checks pass, the message is queued and the handles leave the sender's table, all under
  one lock.
- **Reading.** `chan_read` first checks that the reader's buffer and handle array are big enough (`MsgSize`
  otherwise) and that its table has room for every handle (`NoMem` otherwise). If either fails, the message
  stays queued, handles and all. Otherwise the message is taken and the handles go into the reader's table.
- **A send to a closed peer** fails with `Pipe`, and the handles stay with the sender.
- **Handles that can never be read.** A handle queued towards an end that closes, or sent into a ring of
  channels nobody can reach, is closed (its peer sees `Pipe`). Unreachable rings are collected when a process
  ends and when the channel limit is reached.
- **Audit.** `ipc` counts the handles that have moved between processes since boot. With `ipc trace <pid>`
  (admin), each transfer by or to that process is logged by channel end, not just by handle number:
  `ipc: group G sent a handle through channel C end 0: handle 5 (channel X end 0)` and
  `ipc: group G received through channel C end 1: channel X end 0 as handle 7`.

## 6. Peer termination

When a process ends, the kernel closes all its handles, and closing an end also wakes the waiters of every channel
whose end was queued inside it. A parent's `wait` returns only once the child's handles are closed, so after
`wait` the parent sees every end the child held as closed. The outcomes do not depend on timing:

| The peer ends while ... | The survivor sees |
|---|---|
| messages it wrote are queued, unread | each message read in order, then `Pipe` |
| a message with handles is queued towards it, unread | those handles are closed; their peers read what is left, then `Pipe` |
| it is blocked in `chan_wait` or `msg_recv` | its end closes; the survivor's `chan_wait` wakes, and the read gives `Pipe` |
| the survivor is blocked in `chan_wait` on the shared channel | the wait returns that handle's index; the read gives `Pipe` |
| its connection waits unaccepted on a listener | `sock_accept` still returns the connection; its bytes are read, then `Pipe` |
| it wrote bytes into a pipe or connection | every byte written is read, then `Pipe` |
| the survivor writes to it afterwards | `Pipe`; handles in the write stay with the survivor |
| the survivor sends it a mailbox message afterwards | `Srch` |
| it held a listener | the name is free again; connections not accepted are closed, and their connectors see `Pipe` |

The bytes and messages a dead peer had queued count against its writer's budget until they are read or
dropped (section 3).

## 7. Tracing

- **IPC trace (development).** `ipc trace <pid>` (admin) logs every IPC call of that process group to the
  serial log, with its first three arguments and its result: a number, an error name, or `blocked`. Handle
  transfers get the audit lines from section 5. `ipc trace off` stops it. One process group is traced at a
  time. The trace adds one atomic load per system call while it is off.
- **System-call trace.** `trace` (ABI 1.14) records any process's calls into a ring for a tracer process. It
  is not limited to IPC.

## 8. Service protocols and their versions

Some IPC between the kernel and its ring-3 services is a protocol of its own: a control block in shared
memory plus a doorbell message. Each such protocol has a version:

| Protocol | Defined in | How the version is carried | Version |
|---|---|---|---|
| Desktop (`desktopd`) | `abi/deskipc.rs` | `VERSION` in the control block | 34 |
| File systems (`fsd`) | `abi/fsipc.rs` | `VERSION` in the control block | 2 |
| Network (`netd`) | `abi/netipc.rs` | `VERSION` in the control block | 4 |
| Media decoder (`mediad`) | `abi/mediaipc.rs` | `VERSION` in the control block | 6 |
| Documents (`pdfd`, and the program that has the document) | `abi/pdfipc.rs` | with the ABI (call `helper_open`, 1.40) | 1 |
| GPU workers (`gpud`, and the program it computes for) | `abi/gpuipc.rs` | with the ABI (call `helper_open`, 1.46) | 3 (images and drawing; marks (stencil) and four samples as parts with a number at the end of a drawing; images of halves; copies between images, counts out of a buffer; whole pictures in memory lent to the worker; requests and words are only added) |
| Messages to the GPU (`gpud`, `virtio-gpu` and the kernel) | `abi/gpubox.rs` | with the ABI (call `gpu_kick`, 1.46); the three are built together | - |
| Power port (`powerd`) | `abi/poweripc.rs` | `VERSION` in the control block | 3 |
| Printing (`printd`) | `abi/printipc.rs` | `VERSION` in the control block | 7 |
| Sound (`soundd`, and every program that plays) | `abi/soundipc.rs` | with the ABI (call `sound`) | 1.38 |
| Speech (`speechd`) | `abi/speechipc.rs` | messages only; the kernel and `speechd` are built together | - |
| Updates (`updaterd`) | `abi/updateipc.rs` | `VERSION` in the control block | 2 |
| Service manager messages (`svc`) | `initd/src/aurora.rs`, `userland/src/lib.rs` (`svc`) | the `version` request, answered `svc <n>` | 1 |

The rules:

1. **Compatible change.** A new request, a new field in space that was reserved, or a new answer value
   that old peers never receive keeps the version number. The new request is documented where it is defined,
   with the version that added it.
2. **Incompatible change.** A removed or renamed request, a field that moved or changed meaning, or a reply
   of another shape raises the version. The kernel uses a service's control block only when its `MAGIC` and
   `VERSION` match its own, so a service built for another version is never spoken to.
3. **Same build.** Services that ship with the kernel are built and signed with it, so in practice both
   sides change together. The version check catches a mixed image.
4. **The system-call ABI is separate.** It follows [ABI-POLICY.md](ABI-POLICY.md) (`ABI_MINOR`, `since()`).
   ABI 1.18 added the IPC byte budgets: a write that used to succeed may now answer `Again`, which callers
   already had to handle for full queues.

Printing protocol version 5 uses an odd/even `status_gen`: the daemon marks the generation odd before changing
its status buffer, writes the length and bytes, then publishes the next even generation. The kernel copies only
an even snapshot whose generation is unchanged after the copy. Job visibility is separately checked against the
kernel's submitting-UID table; the textual username reported by the daemon does not authorize visibility.

### Service manager messages (`svc`, version 1)

These are mailbox messages: words separated by single spaces, at most `MSG_MAX` bytes.

```
to init:   ready                      a supervised service says it is up (ready = "notify" units)
           connect <endpoint>         ask for an endpoint (needs the unit's ipc:<endpoint> grant)
           version                    ask for this protocol's version
           pong                       a service answers init's ping (its [health] check)
           stash <key> [value]        a service saves (no value: deletes) an entry of its restart-safe state
           restore <n>                a service asks for entry n of its saved state
           status | start <unit> | stop <unit> | activate <endpoint> | restart <unit>
                                      control (not from supervised services)
           shutdown | exit <pid> | session <uid> | session-end <uid>   the kernel only
from init: granted <endpoint> <pid>   the owner's pid, to the client
           refused <endpoint> <why>   why: no-such-endpoint, unknown-client, not-permitted, unavailable, busy
           client <endpoint> <pid>    to the owner: the client that was granted
           svc <version>              the answer to version
           ping                       a health check: answer pong within the unit's timeout_ms
           stop                       finish and exit within the unit's [stop] grace_ms
           stash <n> <key> <value>    entry n of the saved state, the answer to restore
           stash-end <count>          past the last entry
           stash-refused <key> <why>  why: bad-key, value-too-long, full
```

`pong`, `stash` and `restore` were added without a version change (rule 1). agentd, the per-user manager,
speaks the same protocol to the services it starts.

Init ignores a malformed message and logs it. A request from a process that may not make it is refused and
logged; nothing is sent back.

## 9. Tests

- **`ipctest` (QEMU process suite)** checks sections 3 to 6:
  - the account budget stops writes before the queues are full, a read pays back, and closing pays back
    everything;
  - a failed send keeps its handles, a bad handle fails the whole send, a full handle table gives `NoMem`
    with the message kept;
  - the deadlines, a signal ending a wait with `Intr`, and each peer-termination row of section 6 except the
    mailbox and listener ones.
- **`ipctest trace`** checks the trace and the audit lines. The suite also checks the `ipc` report.
- **`chantest` and `socktest`** check the limits, capability transfer to a child, collection of unreachable
  channels, pipes, listeners, the backlog and names.
- **`initd` host tests** check the `svc` grammar, including `version`.
- **`sysfuzz`** fuzzes the IPC calls with random arguments and handles.
