# Wireless and mobile broadband

## Wi-Fi station (stage 1)

netd, the network's sole authority, runs the Wi-Fi station: the `wifiproto` crate (no_std, host-tested). It works
on 802.11 MPDUs and knows nothing of radios.

- **Frames:** MAC headers, beacons and probe responses (SSID, channel, RSN element), probe requests, open-system
  authentication, association, deauthentication, data frames with LLC/SNAP.
- **Security:** open networks, WPA2-Personal (RSN with CCMP for group and pairwise traffic, PSK) and
  WPA3-Personal (SAE, CCMP, protected management frames required; see below). Others (WEP, WPA/TKIP, enterprise,
  PSK with management frame protection required) are listed by a scan but not joined.
- **Keys:** PBKDF2-HMAC-SHA1 (4096 rounds) from the passphrase and SSID to the PMK; PRF-384 to KCK, KEK and TK.
  As supplicant it checks message 3's MIC, nonce and RSN element, unwraps the group key (AES key wrap) and installs
  both keys. CCMP (AES-CCM, 8-byte MIC) protects data. Receive replay counters are kept per key; a frame failing
  its check, replayed, or unprotected on a WPA2 network is dropped and counted.
- **Timers:** a scan listens 400 ms. Authentication and association are tried 3 times, 250 ms apart. The
  handshake must finish within 3 s, which is what a wrong passphrase looks like from the station.
- **Checks:** the standard's test vectors (802.11 Annex J: PSK, PRF and CCMP; RFC 3394 key wrap; RFC 4493
  AES-CMAC), and an authenticator in the crate's tests: join, data both ways under both keys, replay, forgery, a
  wrong passphrase, open networks, retries, WPA3.

## WPA3-Personal

- **SAE** (802.11-2020 12.4) on group 19 (NIST P-256, the `p256` crate), with the password element found by
  hunting and pecking: all 40 rounds run whatever round finds it, and the parity choice is made the same way in
  each. The station refuses a reflected commit, a scalar out of range, and an element off the curve. The KDF gives
  the KCK, which keys the confirms, and a PMK that is new at every join. A commit or confirm with no answer is sent
  again 250 ms later (3 times); the whole exchange must finish within 2 s, which is what a wrong passphrase looks
  like from the station: the access point does not answer a confirm that does not check.
- **The handshake** for AKM 8: key descriptor version 0, the SHA-256 KDF for the PTK, AES-CMAC MICs. Message 3
  must carry the integrity group key (IGTK KDE: key id, the last packet number used, the key).
- **Management frame protection**, required: once connected, a deauthentication or disassociation to us must be
  protected with CCMP under the pairwise key, and one to everyone must carry a valid BIP-CMAC-128 element whose
  packet number has not been seen. Anything else is dropped and counted, so a forged unprotected deauthentication
  no longer disconnects. Our own deauthentication goes protected.
- **What is remembered.** SAE makes a fresh PMK each time, so a PMK cannot join again: for a WPA3 network the
  kernel keeps the passphrase itself, as "sae:" and its hex, in the same private `/etc/aura/wifi`. netd's join
  answer says which to keep (32 and the PMK for WPA2, 1 for "the passphrase you sent" for WPA3); netd hands it
  back to no one. A remembered WPA3 network is joined with the stored passphrase, by `net wifi join <name>`, the
  menu, or netd on its own.
- **Checks.** No published SAE test vector could be fetched here (the usual source is another project's
  repository), so the crate's SAE is checked three ways: its two sides agree; the password element and KDF output
  for fixed inputs equal those of `scripts/wifiap.py`, whose P-256 arithmetic and KDF are written apart from it
  (`sae_matches_the_independent_access_point`); and the QEMU suite joins that access point. A conformance check
  against standard vectors is still open.

**The radio link.** No chipset driver yet. The radio is simulated over the network adapter: each MPDU travels
broadcast in an Ethernet frame of EtherType 0x88B5, behind a 4-byte air header (version 1, channel, signal in
dBm, 0; `abi/netipc.rs`). While joined, the interface follows the radio, not the wire: smoltcp's frames go out
over Wi-Fi and wired frames are ignored. Joining or leaving starts a fresh DHCP lease. The MTU is 52 bytes
smaller over the radio, for the extra headers and CCMP.

**The firewall still decides.** The kernel's firewall sees only encrypted frames on the wire, so netd hands back
every frame it decrypts (slot flag `SLOT_JUDGE_IN`) and every frame it would encrypt (`SLOT_JUDGE_OUT`). Only what
the firewall admits or releases comes back to it (`SLOT_ADMITTED`, `SLOT_RELEASED`). Rules and connection
tracking therefore apply to Wi-Fi exactly as to Ethernet.

**Commands.** `net wifi` shows the status. `net wifi scan` lists the networks heard, strongest first.
`net wifi join <name> [<passphrase>]` scans first if the network has not been heard, then waits for the
handshake. `net wifi leave` sends a deauthentication. Any user may join, as on other desktop systems.

**Remembered networks.** A network joined once is remembered. netd hands the kernel the PMK it derived (in the
join's answer), and the kernel keeps it in `/etc/aura/wifi`: one line per network, the SSID and PMK in hex, or
"open". The file is private to the system, like the account and audit-key files; ordinary users are refused
("access denied by sphere"). The passphrase is never stored. At each start of netd, the kernel tells it the list
(`WIFI_KNOWN`). netd then decides by itself, as the network's authority: while not connected it scans every 5 s
and joins the strongest remembered network in range, waiting 30 s after a failure. `net wifi leave` pauses this
until the next join. `net wifi known` lists the names; `net wifi forget <name>` removes one, and leaves it if it
is the network in use.

**The Wi-Fi menu.** The signal icon on the desktop's bar opens it (`gfx/src/wifimenu.rs`). On opening it scans,
then lists the networks heard, strongest first. Each row shows signal bars, a lock for WPA2 or WPA3, "saved" for a
remembered network, and a tick for the one in use; a Disconnect row follows. A click joins an open or remembered
network; for a remembered WPA2 network the kernel sends netd the stored PMK in place of a passphrase. For a new
WPA2 network the menu shows a passphrase field: typed text appears as dots, Enter joins, Escape steps back. The
text is zeroed once used, and when the screen locks. The menu only asks; netd decides and does the work. It uses
desktop calls 46 to 48 (`wifi_networks`, `wifi_join`, `wifi_leave`). It works from the keyboard: Up and Down
choose a row, Enter joins, Escape closes. The screen reader says each row with its state ("AuroraNet, list item,
secure, saved, 1 of 2") and the passphrase field by its length only. Its trace lines (`wifi menu: ...`) name
networks, never what was typed.

**Settings > Wi-Fi** (the seventh tab) shows the network in use and how ("Connected to 'AuroraNet' (WPA2-Personal,
CCMP), channel 6, -42 dBm") or "Not connected", a Disconnect button, and the remembered networks, most recent first,
each with its security. Forget selected network (or Delete) forgets the chosen one, leaving it if in use; Up, Down,
Home and End choose. Joining stays in the bar's menu. The page asks again each time it is shown and after each
action, through desktop calls 49 to 51 (`wifi_known`, `wifi_forget`, `wifi_status`); the screen reader says each
row with its security. Trace lines start `wifi page:`.

**The bar's signal icon** shows the state: a faint fan, struck out, while not connected, and a fan with one to three lit parts by signal
(-55 dBm and better three, -70 and better two) while connected. Every 3 s the kernel asks netd for the status,
only when the radio can be in use (a network remembered, or a join since boot), and sends a change to the
desktop (`NetState`, since deskipc version 9), which damages only the icon. The menu and Settings update it at once
from what they learn; after any join, leave, scan or forget through the kernel, the next check sends the state
even if it looks unchanged, so the two never disagree for longer than one check. The trace line is `bar: wifi connected, N bar(s)` or `bar: wifi not connected`.

**Secrets.** The join line is kept out of terminal echo, history and the trace ("net [arguments hidden]"). netd
zeroes the request buffer and its copy of the passphrase, and keeps only the PMK while joined. Keys are zeroed
when the station leaves or fails. No log line carries a passphrase or a key.

**Tests.** `ONLY=wifi` boots with the adapter on a QEMU `dgram` back end to `scripts/wifiap.py`, an access point
written apart from wifiproto (Python's hashlib and hmac, and the `cryptography` package's AES-CCM and key wrap).
It beacons three networks (AuroraNet with WPA2 on channel 6, AuroraNet6 with WPA3 on channel 1, AuroraCafe open on
channel 11) and runs the authenticator; for AuroraNet6 also SAE, the IGTK and the check of protected management
frames, with P-256 written out in Python. Behind it sit ARP, DHCP, ICMP echo and UDP echo at 10.42.0.1. The suite covers:

- a scan, and a wrong passphrase refused by the access point;
- a join, and a DHCP lease sent broadcast under the group key;
- ping and UDP echo;
- `net firewall deny icmp` dropping pings over the radio, then a reset;
- the bar's signal icon lit after the join and faint after leaving;
- Settings > Wi-Fi: the state, Disconnect, the two remembered networks read out with their security, and one
  forgotten with Delete (the file rewritten);
- the station's counters (no frame dropped), and leaving;
- the passphrase appearing nowhere in the serial log;
- the network remembered, and the file refused to an ordinary user;
- a restart with the same disk, after which netd rejoins by itself and DHCP follows;
- `net wifi forget`, which leaves the network and rewrites the file;
- the PMK appearing in neither boot's log;
- the desktop menu: a remembered network joined with a click, Disconnect, a new network's passphrase typed in the
  menu (a wrong one first), and nothing typed reaching the log;
- WPA3: a wrong passphrase (the access point's confirm check fails), a join with SAE and protected management
  frames, a DHCP lease, a forged unprotected deauthentication ignored (and counted as dropped), our protected
  deauthentication checked by the access point, the network rejoined by netd from its stored passphrase after the
  restart, and the passphrase (as text or hex) in neither boot's log.

Without python3-cryptography the suite is reported as a limit.

**Next:** a chipset driver (in ring 3, like the Ethernet drivers) behind the same MPDU interface; group rekeying; SAE hash-to-element (H2E) and checks against
standard SAE vectors.

## Detection

The `devices` inventory identifies PCI 802.11 class devices and labels
selected generic network-class devices as Wi-Fi candidates, not confirmed
radios. The `usb` inventory reports CDC MBIM when an enumerated USB
configuration advertises the MBIM control interface and functional
descriptor, including composite devices. Detection never starts a radio,
loads firmware, authorizes a modem session, or sends subscriber data.

Linux drivers are references for native Aurora drivers, not loadable Aurora
packages. For Wi-Fi, the first real port needs a specific chipset and its
redistributable firmware, with a native bus and DMA interface, 802.11 scan and
association, regulatory enforcement, and WPA key management. The Linux
[wireless documentation](https://wireless.docs.kernel.org/en/latest/) and
[mac80211 driver API](https://docs.kernel.org/driver-api/80211/mac80211.html)
describe the reference split. Test radio-off behavior and WPA connectivity
on hardware before enabling networking by default.

For mobile broadband, use Linux's [CDC MBIM driver contract](https://docs.kernel.org/networking/cdc_mbim.html)
as the reference for a native USB bulk data path and a separate userspace
control service. SIM unlock, APN configuration, cellular registration,
connection lifecycle, and IP configuration are not implemented yet.
