# Test images from dfVFS

These small disk images come from the test data of
[dfVFS](https://github.com/log2timeline/dfvfs/tree/main/test_data)
(log2timeline project, Apache License 2.0). They were made on macOS and
Linux by other software, so they let AuroraOS's read-only drivers be checked
against file systems Aurora did not write:

| File | Made by | Contents |
|---|---|---|
| apfs.raw.gz | macOS (APFS) | passwords.txt, a_directory/{a_file, another_file}, a_link |
| ext4.raw.gz | Linux mkfs.ext4 | same files |
| ntfs.raw.gz | Windows/ntfs-3g | same files |
| iso9660.raw.gz | mkisofs | same files, plain ISO 9660 names |
| hfsplus.raw.gz | macOS (HFS+) | same files (detected only) |

The tests gunzip them to a temporary directory.
