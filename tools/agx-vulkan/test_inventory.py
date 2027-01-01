import tempfile
import unittest
from pathlib import Path

from inventory import inventory

class InventoryTests(unittest.TestCase):
    def make_device(self, root, bdf, vendor, cls=0x030000):
        path = root / bdf
        path.mkdir()
        for name, value in dict(vendor=vendor, device=0x0201, revision=2,
                                subsystem_vendor=vendor, subsystem_device=1, **{"class": cls}).items():
            (path / name).write_text(hex(value))
        (path / "driver").symlink_to("/drivers/example")
        (path / "iommu_group").symlink_to("/iommu_groups/7")
        (path / "resource").write_text("0x100000000 0x100000fff 0x200\n" + "0 0 0\n" * 5)
        return path

    def test_four_vendors_and_no_audio(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for i, v in enumerate([0x1002, 0x8086, 0x10de, 0x1ed5]):
                self.make_device(root, f"0000:00:0{i}.0", v)
            self.make_device(root, "0000:00:03.1", 0x1ed5, 0x040300)
            self.make_device(root, "not-a-bdf", 0x1ed5)
            found = inventory(root)
            self.assertEqual([x["vendor"] for x in found], ["amd", "intel", "nvidia", "mtt"])
            self.assertEqual(found[0]["bars"][0]["bytes"], 4096)
            self.assertEqual(found[0]["driver"], "example")
            self.assertEqual(found[0]["iommu_group"], "7")

    def test_missing_or_invalid_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            d = self.make_device(root, "0000:01:00.0", 0x10de)
            (d / "resource").write_text("0x2000 0x1000 0x200\n")
            (d / "revision").unlink()
            (d / "driver").unlink()
            self.assertIsNone(inventory(root)[0]["bars"])
            self.assertIsNone(inventory(root)[0]["revision"])
            self.assertIsNone(inventory(root)[0]["driver"])
            (d / "device").write_text("0xffff")
            self.assertEqual(inventory(root), [])

if __name__ == "__main__":
    unittest.main()
