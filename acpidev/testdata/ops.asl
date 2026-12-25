DefinitionBlock ("t.aml", "DSDT", 2, "AURORA", "AMLTEST", 1) {
  Name (GINT, 0x1234) Name (GSTR, "hello") Name (GBUF, Buffer (6) {1,2,3,4,5,6}) Name (GPKG, Package (4) {1, "two", Buffer(2){3,3}, Package(2){4,5}})
  Name (EBUF, Buffer (0) {}) Name (PNAM, Package (3) { GINT, GSTR, LATE }) Name (LATE, 0x77)
  Mutex (MTX0, 0) Event (EVT0)
  OperationRegion (RAM0, SystemMemory, 0x1000, 0x100)
  Field (RAM0, ByteAcc, NoLock, Preserve) { FA0, 3, FA1, 5, FA2, 16, , 4, FA3, 12, FA4, 100 }
  Field (RAM0, DWordAcc, NoLock, WriteAsOnes) { Offset (0x20), FB0, 7, FB1, 30, FB2, 64, FB3, 1 }
  Field (RAM0, AnyAcc, NoLock, WriteAsZeros) { Offset (0x40), FC0, 8, FC1, 24, FC2, 13, FC3, 40 }
  Field (RAM0, ByteAcc, NoLock, Preserve) { Offset (0x60), IDX, 8, DAT, 8, BNK, 8 }
  IndexField (IDX, DAT, ByteAcc, NoLock, Preserve) { IX0, 8, IX1, 4, IX2, 4 }
  BankField (RAM0, BNK, 3, ByteAcc, NoLock, Preserve) { Offset (0x70), BK0, 8, BK1, 8 }
  Method (T001) { Return (Add (3, 4)) }
  Method (T002) { Return (Subtract (3, 4)) }
  Method (T003) { Return (Multiply (0xFFFFFFFFFFFFFFFF, 3)) }
  Method (T004) { Local1 = 0 Divide (100, 7, Local0, Local1) Return (Package (2) {Local0, Local1}) }
  Method (T005) { Return (Package () { 1 << 63, 1 << 64, 0xF0 >> 4, 0xF0 >> 70, 0x55 & 0xF, ~5, 0x50 | 5, 0xFF ^ 0xF, 100 % 7 }) }
  Method (T006) { Return (Package () { NAnd (0xF0, 0x30), NOr (0xF0, 0x0F), FindSetLeftBit (0x80), FindSetLeftBit (0), FindSetRightBit (0x80), FindSetRightBit (0) }) }
  Method (T007) { Return (Concatenate ("abc", "def")) }
  Method (T008) { Return (Concatenate ("abc", 0x12AB)) }
  Method (T009) { Return (Concatenate (0x12, 0x34)) }
  Method (T010) { Return (Concatenate (Buffer(){1,2}, Buffer(){3})) }
  Method (T011) { Return (Concatenate (Buffer(){1,2}, 0x55)) }
  Method (T012) { Return (Concatenate ("abc", Buffer(){0x1F,2,0xAB})) }
  Method (T013) { Return (Concatenate (Buffer(){1,2}, "xyz")) }
  Method (T014) { Return (Concatenate (1, "12")) }
  Method (T015) { Return (ToInteger ("123")) }
  Method (T016) { Return (ToInteger ("0x1F")) }
  Method (T017) { Return (ToInteger (Buffer(){1,2,3})) }
  Method (T018) { Return (ToHexString (0x12AB)) }
  Method (T019) { Return (ToHexString (Buffer(){0x1F,2,0xAB})) }
  Method (T020) { Return (ToDecimalString (0x12AB)) }
  Method (T021) { Return (ToDecimalString (Buffer(){0x1F,2,0xAB})) }
  Method (T022) { Return (ToBuffer (0x1234)) }
  Method (T023) { Return (ToBuffer ("abc")) }
  Method (T024) { Return (ToString (Buffer(){0x41,0x42,0,0x43}, Ones)) }
  Method (T025) { Return (ToString (Buffer(){0x41,0x42,0x43}, 2)) }
  Method (T026) { Return (Mid ("hello world", 3, 5)) }
  Method (T027) { Return (Mid (Buffer(){1,2,3,4}, 2, 9)) }
  Method (T028) { Return (Mid ("abc", 9, 2)) }
  Method (T029) { Return (Package () { "abc" == "abc", "abc" < "abd", "abc" > "ab", Buffer(){1} == Buffer(){1}, Buffer(){1,2} > Buffer(){1}, 1 == "1", "0000000000000001" == 1, 3 != 4, 3 >= 4, 3 <= 4 }) }
  Method (T030) { Return (Package () { 0 && 1, 2 && 3, 0 || 0, 0 || 5, !0, !7 }) }
  Method (T031) { Return (SizeOf (GSTR) + SizeOf (GBUF) * 16 + SizeOf (GPKG) * 256) }
  Method (T032) { Local0 = "abcd" Return (SizeOf (Local0)) }
  Method (T033) { Return (Package () { ObjectType (GINT), ObjectType (GSTR), ObjectType (GBUF), ObjectType (GPKG), ObjectType (FA0), ObjectType (MTX0), ObjectType (EVT0), ObjectType (RAM0), ObjectType (T001), ObjectType (Local0), ObjectType (\_SB), ObjectType (Debug) }) }
  Method (T034) { Return (DerefOf (GPKG [1])) }
  Method (T035) { Return (DerefOf (DerefOf (GPKG [3]) [1])) }
  Method (T036) { Name (LPKG, Package (2) {1,2}) LPKG [0] = 0x99 LPKG [1] = "str" Return (LPKG) }
  Method (T037) { Name (LBUF, Buffer (4) {1,2,3,4}) LBUF [2] = 0x1FF Return (LBUF) }
  Method (T038) { Local0 = Buffer (8) {1,2,3,4,5,6,7,8} CreateWordField (Local0, 1, WF) CreateDWordField (Local0, 4, DF) CreateBitField (Local0, 3, BF) CreateByteField (Local0, 0, YF) WF = 0xABCD DF = DF + 1 BF = 1 Return (Package () {Local0, WF, DF, BF, YF}) }
  Method (T039) { Local0 = Buffer (16) {} CreateField (Local0, 3, 13, FF) FF = 0x1ABC CreateField (Local0, 32, 80, GG) GG = Buffer () {1,2,3} Return (Package () {Local0, FF, GG}) }
  Method (T040) { Name (NI, 5) NI = "1F" Name (NS, "x") NS = 0x1F Name (NB, Buffer (3) {9,9,9}) NB = 0x01020304 Return (Package () {NI, NS, NB}) }
  Method (T041) { Name (NB, Buffer (3) {9,9,9}) NB = "a" Name (NC, Buffer (2) {9,9}) NC = Buffer () {1,2,3,4} Name (ND, "zz") ND = Buffer () {1,2} Return (Package () {NB, NC, ND}) }
  Method (T042) { Name (NI, 5) CopyObject ("str", NI) Return (NI) }
  Method (M1, 2) { Arg0 = Arg1 Return (Arg0) }
  Method (T043) { Name (NI, 5) M1 (RefOf (NI), 9) Return (NI) }
  Method (T044) { Local0 = 5 M1 (RefOf (Local0), 9) Return (Local0) }
  Method (T045) { Local0 = 5 M1 (Local0, 9) Return (Local0) }
  Method (T046) { Local0 = 0 Local1 = 0 While (Local0 < 10) { Local0++ If (Local0 == 3) { Continue } If (Local0 == 8) { Break } Local1 += Local0 } Return (Local1) }
  Method (T047) { Switch (GINT) { Case (1) { Return (1) } Case (0x1234) { Return (2) } Default { Return (3) } } Return (4) }
  Method (FACT, 1) { If (Arg0 <= 1) { Return (1) } Return (Arg0 * FACT (Arg0 - 1)) }
  Method (T048) { Return (FACT (10)) }
  Method (T049) { Return (Match (Package () {1, 5, 9, 12}, MGE, 5, MLT, 12, 2)) }
  Method (T050) { Return (Match (Package () {1, 5, 9, 12}, MEQ, 77, MTR, 0, 0)) }
  Method (T051) { Return (Package () { FromBCD (0x1234), ToBCD (1234) }) }
  Method (T052) { Return (CondRefOf (NOPE)) }
  Method (T053) { If (CondRefOf (GINT, Local0)) { Return (DerefOf (Local0)) } Return (0) }
  Method (T054) { FA0 = 5 FA1 = 0x1F FA2 = 0xBEEF FA3 = 0x123 Return (Package () {FA0, FA1, FA2, FA3}) }
  Method (T055) { FA4 = Buffer () {1,2,3,4,5,6,7,8,9,10,11,12,13} Return (FA4) }
  Method (T056) { FB0 = 0x55 FB1 = 0x2AAAAAAA FB2 = 0x1122334455667788 FB3 = 1 Return (Package () {FB0, FB1, FB2, FB3}) }
  Method (T057) { FC0 = 0xFF FC1 = 0xABCDEF FC2 = 0x1FFF FC3 = 0x1234567890 Return (Package () {FC0, FC1, FC2, FC3}) }
  Method (T058) { IX0 = 0x5A Return (Package () {IDX, DAT}) }
  Method (T059) { BK0 = 0x5A Return (Package () {BNK, BK0}) }
  Method (T060) { Return (Package () { Acquire (MTX0, 0xFFFF), Acquire (MTX0, 0) }) }
  Method (T061) { Signal (EVT0) Local0 = Wait (EVT0, 10) Return (Local0) }
  Method (T062) { Return (PNAM) }
  Method (T063) { Return (DerefOf (PNAM [2])) }
  Method (T064) { Return (_OSI ("Windows 2015")) }
  Method (T065) { Return (_OSI ("Linux")) }
  Method (T066) { Return (_REV) }
  Method (T067) { Return (ConcatenateResTemplate (ResourceTemplate () { IO (Decode16, 0x60, 0x60, 1, 1) }, ResourceTemplate () { IRQNoFlags () {1} })) }
  Method (T068) { Local0 = GBUF Local0 [0] = 0x77 Return (Package () {Local0, GBUF}) }
  Method (T069) { Local0 = GPKG Local0 [0] = 0x77 Return (Package () {DerefOf (Local0 [0]), DerefOf (GPKG [0])}) }
  Method (T070) { Local0 = RefOf (GINT) Return (DerefOf (Local0) + 1) }
  Method (T071) { Local0 = "abc" Local0 [1] = 0x58 Return (Local0) }
  Method (T072) { Name (VP, Package (Add (1, 2)) {7}) Return (SizeOf (VP)) }
  Method (T073) { Return (Package (4) {1, 2}) }
  Method (T074) { EBUF = Buffer () {1,2,3} Return (EBUF) }
  Method (T075) { Return ("12" + 1) }
  Method (T076) { Return (Buffer () {1,1} + 1) }
  Method (T077) { Return (ToInteger ("0xZZ")) }
  Method (T078) { Return (Concatenate (GINT, Buffer () {1})) }
  Device (DEV0) { Name (_HID, EisaId ("PNP0C0A")) Name (_UID, 1) Method (_STA) { Return (0x1F) } Name (LVAL, 3) Method (UPPR) { Return (^LVAL + GINT) } }
  Method (T079) { Return (\DEV0.UPPR ()) }
  Method (T080) { Return (\DEV0._STA ()) }
  Alias (GINT, ALIA)
  Method (T081) { ALIA = 0x4321 Local0 = GINT GINT = 0x1234 Return (Package () {Local0, ALIA}) }
  Method (T082) { Return (ToInteger (Buffer (9) {1,0,0,0,0,0,0,1,1})) }
  Method (T083) { Return (Mid (0x123456789ABCDEF0, 2, 3)) }
  Method (T084) { Name (PK, Package () {1, 2}) PK [0] = GPKG PK [1] = RefOf (GINT) Return (DerefOf (DerefOf (PK [0]) [1])) }
  Method (T085) { Local0 = Package () {1, 2} Local1 = Local0 Local1 [0] = 9 Return (DerefOf (Local0 [0])) }
  Method (MS, 1) { Arg0 [0] = 0x42 }
  Method (T086) { Local0 = Buffer () {1, 2} MS (Local0) Return (Local0) }
  Method (T087) { Return (1 / 1) }
  Method (T088) { Fatal (1, 2, 3) Return (1) }
  Method (T089) { Return (1 / 0) }
  Method (T090) { Return (DerefOf (GPKG [7])) }
  // As laptop firmware does it: the embedded controller behind a mutex, a package filled in place.
  OperationRegion (ECF0, EmbeddedControl, 0, 0xFF)
  Field (ECF0, ByteAcc, Lock, Preserve) { BRC0, 8, BRC1, 8, BST0, 8, , 3, BLOW, 1, Offset (0x10), BNAM, 64, BVOL, 16 }
  Name (PBST, Package (4) { 0, 0xFFFFFFFF, 0xFFFFFFFF, 0 })
  Method (B1B2, 2, NotSerialized) { Return ((Arg1 << 8) | Arg0) }
  Method (T091, 0, Serialized) {
    If (Acquire (MTX0, 0x1388) == 0) {
      BRC0 = 0x34 BRC1 = 0x12 BST0 = 1 BLOW = 1 BVOL = 12000
      PBST [0] = BST0 PBST [2] = B1B2 (BRC0, BRC1) PBST [3] = BVOL
      If (BLOW) { Local0 = DerefOf (PBST [0]) Local0 |= 4 PBST [0] = Local0 }
      Release (MTX0)
    }
    Return (PBST)
  }
  Method (T092) { BNAM = "BAT" Return (BNAM) }
  Method (T093) { Local0 = 0 Local1 = 5 While (Local1) { Local1-- Local2 = 3 While (One) { If (Local2 == 0) { Break } Local2-- Local0++ } } Return (Local0) }
  Method (ALLO, 0) { Return (Ones) }
  Method (T094) { Return (Package () { ALLO () + 1, 0 - 1, 0x7FFFFFFFFFFFFFFF * 2, FindSetLeftBit (Ones) }) }
  Method (T095) { Local0 = Buffer () {1, 2, 3} Local1 = Local0 Local1 [0] = 9 Return (Package () { Local0, Local1 }) }
  Method (T096) { Local0 = Package () { Package () { 1, 2 }, 3 } DerefOf (Local0 [0]) [1] = 7 Return (Local0) }
  Method (T097) { Local0 = RefOf (GBUF) Return (SizeOf (Local0)) }
  Method (T098) { Local0 = GPKG [3] Return (ObjectType (Local0)) }
  Method (T099) { Return (ObjectType (DerefOf (GPKG [2]))) }
  Method (T100) { Name (XX, 1) XX++ XX += 5 XX <<= 2 XX ^= 3 Return (XX) }
  Method (T101) { If (0) { Return (1) } ElseIf (GINT == 0x1234) { Return (2) } Else { Return (3) } }
  Method (T102) { Return (Package () { "a" != "b", "B" < "a", "" == "", Buffer (2) {} == Buffer () {0, 0} }) }
  Method (T103) { Return (ToInteger ("  42")) }
  Method (T104) { Return (ToInteger ("0x123456789ABCDEF01")) }
  Method (T105) { Return ("0x12" + 0) }
  Method (T106) { Return (ToString (Buffer () {0x41, 0x42, 0x43, 0}, 0)) }
  Method (T107) { Return (Concatenate (Concatenate ("a", 1), "z")) }
  Method (T108) { Name (NB, Buffer (4) {1, 2, 3, 4}) NB = 5 Return (NB) }
  Method (T109) { Name (NS, "abc") NS = "de" NS [0] = 0x5A Return (NS) }
  Method (T110) { Return (Timer () > 0) }
  Method (R2, 1) { Return (RefOf (Arg0)) }
  Method (T111) { Local0 = GPKG Return (DerefOf (Local0 [2])) }
  Method (T112) { \DEV0.LVAL = 9 Local0 = \DEV0.LVAL \DEV0.LVAL = 3 Return (Local0) }
  Method (T113) { Return (Match (Package () { 1, "x", 3 }, MGT, 1, MTR, 0, 0)) }
  Method (T114) { CreateQWordField (GBUF, 0, QF) Return (QF) }
  Method (T115) { Local0 = "GINT" Return (DerefOf (Local0)) }
  Method (T116) { Local0 = "\\DEV0._UID" Return (DerefOf (Local0)) }
  Method (T117) { FA2 = 0 FA2 = Buffer () {0x11, 0x22, 0x33} Return (FA2) }
  Method (T118) { FA2 = "AB" Return (FA2) }
  Method (T119) { Local0 = FA2 FA2 = 0 Return (FA2) }
  Method (T120) { Return (Concatenate (FA2, "x")) }
}
