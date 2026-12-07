# Remote role on Proxmox (x86 VM or LXC)

The remote role needs two things from the host: the X32 on the LAN (UDP 10023) and, for monitor audio, the X32's X-USB card (USB audio class, 32 x 32 at 48 kHz).

## 1. Network

- Bridge the VM NIC to the LAN that the X32 is on (`vmbr0` on the same physical port or VLAN). No NAT: X32 replies go to the source address.
- Give the VM a fixed IP (DHCP reservation or static).
- WireGuard client in the VM (or on the host) to the WireGuard server at the house. The site must reach `link.bind` of the remote over the VPN only. Open no ports on the router.
- Check: `ping <X32 IP>` from the VM, then `x32rm` logs show `X32 up`.

## 2. USB audio: PCIe passthrough of a USB controller (preferred)

USB device passthrough (`usb0: host=...`) goes through QEMU's emulated xHCI. Isochronous audio transfers then often glitch (clicks, dropouts, xruns). Passing a whole USB controller avoids that: the VM drives the controller directly.

1. Enable IOMMU:
   - BIOS: VT-d (Intel) or AMD-Vi / SVM, and "Above 4G decoding" if offered.
   - Kernel: Intel `intel_iommu=on iommu=pt`; AMD `iommu=pt` (AMD IOMMU is on by default).
     - GRUB: add to `GRUB_CMDLINE_LINUX_DEFAULT` in `/etc/default/grub`, then `update-grub`.
     - systemd-boot (ZFS root): add to `/etc/kernel/cmdline`, then `proxmox-boot-tool refresh`.
   - Reboot. Check: `dmesg | grep -e DMAR -e IOMMU` shows IOMMU enabled.
2. Find a USB controller for the card:
   - `lspci -nn | grep -i usb` lists the controllers.
   - Plug the X32 USB cable into a port, then `lsusb -t` shows which bus (controller) it is on. Use a controller that has no other devices the host needs (keyboard, boot disk).
   - A PCIe USB 3 card (for example Renesas uPD720202 or ASMedia ASM1142) is the easiest: its own IOMMU group, nothing else on it.
   - Check the group: `find /sys/kernel/iommu_groups/ -type l | grep <PCI address>`. Every device in that group goes to the VM.
3. Add it to the VM: Hardware > Add > PCI Device > the controller, "All Functions" on. Machine type `q35`, and "PCI-Express" on.
4. Start the VM. In the VM: `lsusb` shows the Behringer device, `aplay -l` shows the X-USB card (name `XUSB`).
5. In the VM, CPU type `host`, at least 2 cores, and no memory ballooning.

## 3. USB device passthrough (fallback)

If no controller can be passed through:

- Hardware > Add > USB Device > Use USB Vendor/Device ID (the X32 card), "Use USB3" on.
- Expect occasional glitches. Use a larger period in the remote config and watch `x32rm` logs for xruns.

## 4. LXC instead of a VM

An LXC container can use the host's ALSA device. The host drives the USB card; the container only opens `/dev/snd`.

1. On the host: plug in the card, `aplay -l` shows `XUSB`. Keep the host from using it (no PulseAudio/PipeWire on a Proxmox host by default).
2. In `/etc/pve/lxc/<id>.conf`:

   ```
   lxc.cgroup2.devices.allow: c 116:* rwm
   lxc.mount.entry: /dev/snd dev/snd none bind,optional,create=dir
   ```

3. Restart the container. In the container: `ls /dev/snd`, `aplay -l`.
4. Unprivileged container: the `audio` group inside must be able to open `/dev/snd/*`. Either map the host `audio` GID into the container (`lxc.idmap`), or make the device nodes readable on the host with a udev rule for the card (`SUBSYSTEM=="sound", ATTRS{idVendor}=="1397", MODE="0666"`). Check the vendor ID with `lsusb`.
5. Network: bridge the container NIC to the X32 LAN, as for a VM.
6. Real-time priority: the container cannot raise priorities beyond what the host allows. Keep `audio.rt.priority = 0` in the container if `x32rm` logs an error for SCHED_FIFO.

## 5. Install x32rm in the VM or container

```sh
curl -fsSLO https://github.com/daviied/x32-remote-mixer/releases/latest/download/x32rm-linux-x86_64.tar.gz
tar xzf x32rm-linux-x86_64.tar.gz
sudo ./x32rm-linux-x86_64/scripts/install.sh --role remote
```

Remote config keys: `link.peer` (site address over the VPN), `link.x32` (X32 IP:10023), `media.card_device` (`hw:XUSB`), `media.card_channels`, `media.program_channels`. Secrets in `/etc/x32rm/x32rm.env`.

## Troubleshooting

| Problem | Check |
|---|---|
| No `XUSB` in `aplay -l` | Controller or device not passed through; X32 card in USB mode (Setup > Card: X-USB, 32/32). |
| Clicks or dropouts | USB device passthrough: move to controller passthrough. CPU type `host`, no ballooning. Host load. |
| `X32 down` in logs | VM NIC not on the X32 LAN, wrong `link.x32`, firewall in the VM. |
| Link never up | WireGuard handshake (`wg show`), same `X32RM_LINK_PSK` on both sides, `link.peer` port. |
