# 0002. One system-call ABI, grown by minor versions, with a generated reference

Status: Accepted
Date: 2026-12-22 (policy in [ABI-POLICY.md](../ABI-POLICY.md))

## Context
Programs, drivers and the SDK all call the kernel. Hand-written call tables drifted from the code.

## Decision
`abi/syscall.rs` is the single definition of every call, shared by the kernel and userland. The ABI is 1.N:
additions raise the minor, nothing is removed without a major change. `docs/SYSCALLS.md` is generated from
it by `tools/abidoc`, and a host test fails when the document is stale. `scripts/doc-check.py` finds prose
that names an ABI version or call that does not exist.

## Consequences
- Programs test for features with `abi_query`, not version numbers.
- Old calls keep their historic failure value (`u64::MAX`); calls since 1.1 return negative errno.

## Revisit when
A break is unavoidable: it then ships with a compatibility layer for major-1 programs.
