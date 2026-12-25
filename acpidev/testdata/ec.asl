/* A laptop's embedded controller, and a battery and a lid behind it, for scripts/qemu-patches/0003-aurora-ec.patch
   (the acpi suite) and the host tests. Compile with: iasl -p acpidev/testdata/ec acpidev/testdata/ec.asl */
DefinitionBlock ("ec.aml", "SSDT", 2, "AURORA", "ECDEVICE", 1) {
  Scope (\_SB) {
    Device (EC0) {
      Name (_HID, EisaId ("PNP0C09"))
      Name (_GPE, 7)
      Name (_CRS, ResourceTemplate () { IO (Decode16, 0x62, 0x62, 0, 1) IO (Decode16, 0x66, 0x66, 0, 1) })
      Name (ECOK, 0)
      Method (_REG, 2) { If (Arg0 == 3) { ECOK = Arg1 } }
      OperationRegion (ECOR, EmbeddedControl, 0, 0xFF)
      Field (ECOR, ByteAcc, Lock, Preserve) {
        Offset (0x10), BSTA, 8, BRAT, 16, BREM, 16, BVOL, 16, BFUL, 16,
        Offset (0x20), LIDS, 1, , 7, FANW, 8
      }
      Method (_Q17) { Notify (LID1, 0x80) }
      Method (_Q20) { Notify (BAT1, 0x80) }
      Method (_Q40) { Notify (SLB1, 0x80) }
      Method (_Q41) { Notify (PWB1, 0x80) }
      // Wants to write to the controller: refused, and that is the end of it.
      Method (_Q30) { FANW = 0x7F Notify (BAT1, 0x81) }
    }
    Device (BAT1) {
      Name (_HID, EisaId ("PNP0C0A"))
      Name (_UID, 2)
      Method (_STA) { Return (0x1F) }
      Method (_BIF) {
        Local0 = Package (13) { 0, 50000, 0, 1, 11100, 2500, 1250, 100, 100, "", "", "", "" }
        Local0 [2] = ^^EC0.BFUL
        Return (Local0)
      }
      Method (_BST) {
        Local0 = Package (4) { 0, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF }
        If (^^EC0.ECOK) {
          Local0 [0] = ^^EC0.BSTA Local0 [1] = ^^EC0.BRAT Local0 [2] = ^^EC0.BREM Local0 [3] = ^^EC0.BVOL
        }
        Return (Local0)
      }
    }
    Device (SLB1) { Name (_HID, EisaId ("PNP0C0E")) }
    Device (PWB1) { Name (_HID, EisaId ("PNP0C0C")) }
    Device (LID1) { Name (_HID, EisaId ("PNP0C0D")) Name (_PRW, Package (2) { 0x1B, 4 }) Method (_LID) { Return (^^EC0.LIDS) } }
  }
  Scope (\_GPE) {
    Method (_L1B) { Notify (\_SB.LID1, 0x02) }
    Method (_E15) { Notify (\_SB.BAT1, 0x80) }
  }
}
