#!/usr/bin/env bash
# Ten-boot headless QEMU test (see qemu-test.py).
exec python3 "$(dirname "$0")/qemu-test.py" "$@"
