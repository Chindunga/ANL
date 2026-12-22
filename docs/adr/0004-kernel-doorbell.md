# 0004. Requests to the kernel task ring a doorbell that skips the idle halt

Status: Accepted
Date: 2026-12-22 (commit 6520855; numbers in [PERFORMANCE.md](../PERFORMANCE.md))

## Context
Memory, spawn and service requests from processes are served by the kernel task on CPU 0. A request that
arrived while CPU 0 was about to halt waited for the next 10 ms timer tick.

## Decision
A process that needs the kernel task sets a doorbell flag, asks for CPU 0 and wakes it. Before halting, CPU 0
checks the doorbell with interrupts off and skips the halt if it rang.

## Consequences
- A service call fell from 10.2 ms to 1.5 ms; mmap plus unmap from 20.3 ms to 4.7 ms.
- CPU 0 stays the only CPU that serves those requests.

## Revisit when
Serving requests on other CPUs is needed for throughput.
