"""Run and verify a small host Vulkan CTS selection. No certification claim."""
from pathlib import Path
import argparse
import subprocess
import xml.etree.ElementTree as ET

COMMON = (
    "device_init.create_device.basic",
    "device_init.create_device_features2.basic",
    "command_buffers.allocate_single_primary",
    "command_buffers.allocate_single_secondary",
    "command_buffers.execute_small_primary",
    "command_buffers.indirect_compute_dispatch_offsets_0_0",
)
EXTRA = ("maintenance5.flags.image_format_props2", "maintenance5.format.device_format_props2")


def selection(api):
    return ["dEQP-VK.api." + case for case in COMMON + (EXTRA if api == "1.4" else ())]


def verify(log, wanted):
    """Reject an incomplete QPA even when the harness returns success."""
    remaining = set(wanted)
    body = None
    for line in log:
        if line.startswith("#beginTestCaseResult "):
            if body is not None:
                raise ValueError("Nested case")
            body = []
        elif line.startswith("#endTestCaseResult"):
            if body is None:
                raise ValueError("Missing case header")
            root = ET.fromstring("".join(body))
            name = root.get("CasePath")
            results = root.findall("Result")
            if name not in remaining or len(results) != 1 or results[0].get("StatusCode") != "Pass":
                raise ValueError(f"Unexpected, duplicate or unsuccessful case {name}")
            remaining.remove(name)
            body = None
        elif line.startswith("#terminateTestCaseResult"):
            raise ValueError("Terminated test")
        elif body is not None:
            body.append(line)
    if body is not None or remaining:
        raise ValueError(f"Incomplete run, missing {sorted(remaining)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("api", choices=["1.3", "1.4"])
    parser.add_argument("binary", type=Path, help="Built Khronos deqp-vk with its data directory")
    parser.add_argument("--device", type=int, default=1, help="One-based CTS device index")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.device < 1:
        parser.error("Device indices start at 1")
    output = Path(__file__).resolve().parents[2] / "target" / "agx-vulkan" / f"cts-{args.api}-{args.device}"
    output.mkdir(parents=True, exist_ok=True)
    cases = selection(args.api)
    plan = output / "cases.txt"
    plan.write_text("\n".join(cases) + "\n")
    report = output / "results.qpa"
    report.unlink(missing_ok=True)
    subprocess.run([str(binary), f"--deqp-caselist-file={plan}", f"--deqp-log-filename={report}",
                    f"--deqp-vk-device-id={args.device}"], cwd=binary.parent, check=True, timeout=600)
    with report.open(encoding="utf-8") as log:
        verify(log, cases)
    print(f"{len(cases)} host CTS cases passed for the {args.api} selection")


if __name__ == "__main__":
    main()
