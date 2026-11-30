# Wireless and mobile broadband bring-up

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
