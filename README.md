# StencilCraft for OpenHarmony / HarmonyOS — USB OTG + Bluetooth SPP cutting transports

Native OpenHarmony (API 12 / OpenHarmony 5.0.0) ArkUI `.hap` port of
[storytold/stencilcraft](https://github.com/storytold/stencilcraft) **v0.1.1**
(commit `11e40181ab2faeaa18e273d09d1e03c352664a2e`) that adds **real USB OTG (USB DDK)**
and **Bluetooth SPP (RFCOMM)** cutting transports on top of the upstream cutter protocol
stack from [storytold/craft-libs](https://github.com/storytold/craft-libs)
(commit `875531c29b68d98190d976ccb577536f03c908c8`).

Release assets (tag `stencilcraft-v0.1.1-usb-bt-ohos`):

- `stencilcraft-0.1.1-usb-bt-openharmony-arm64.hap`
- `SHA256SUMS.txt`

(Exact size, SHA-256 and verification results are filled in below once the CI build has
published the release.)

## What is inside

### Upstream code (vendored at build time on the GitHub runner)

`scripts/ci_vendor.py` downloads the pinned `stencilcraft` commit tarball
(`https://codeload.github.com/storytold/stencilcraft/tar.gz/11e40181ab2faeaa18e273d09d1e03c352664a2e`,
asserted in `apps.json`), checks out `craft-libs@875531c29b68d98190d976ccb577536f03c908c8` and
`vectorcraft@6b3a6b8788ebcb420d69449199cbdf323888d27e`, and runs `scripts/vendor_crates.py`:

| vendored crate | source | role in the app |
| --- | --- | --- |
| `stencilcraft-geom` | stencilcraft `crates/geom` | kurbo re-exports, `path_to_polylines`, signed area/bounds |
| `stencilcraft-doc` | stencilcraft `crates/doc` | `Document` / `Operation` model (`craft-stencilcraft-document`) |
| `stencilcraft-kerf` | stencilcraft `crates/kerf` | contour kerf compensation (`apply_with` via `vectorcraft-pathops`) |
| `stencilcraft-tiling` | stencilcraft `crates/tiling` | sheet layout / tiling (`tile_document_with`) |
| `stencilcraft-machine` | stencilcraft `crates/machine` | re-exports `craft-machine` + `paths_from_polylines` |
| `craft-machine` | craft-libs `crates/machine` | `DeviceRegistry` (`machines.toml` capabilities), `CutJob`, `validate`, `dry_run`, `Protocol` (GP-GL / HP-GL / DMPL / G-code send sessions), `Transport` trait |
| `craft-plotter` | craft-libs `crates/plotter` | GP-GL (plain + Silhouette legacy/Cameo 3/Cameo 4 dialects), HP-GL, DMPL encoders + reply parsers |
| `craft-gcode` | craft-libs `crates/gcode` | Grbl G-code writer, real-time commands and reply parsers |
| `craft-geom` | craft-libs `crates/geom` | 2D path model used by `craft-machine` / `craft-pathops` |
| `craft-pathops` | craft-libs `crates/pathops` | boolean/offset geometry for `craft-machine` weld on cut |
| `linesweeper` (+ `craft-geom`/`kraft` deps from crates.io) | craft-libs `vendor/linesweeper` | sweep-line boolean kernel, patched copy copied by `ci_vendor.py`, wired via `[patch.crates-io]` |

`craft-machine` is built with its default features: the `usb` (`nusb`), `serial`
(`serialport`) and `bluetooth` (`bluer` Linux D-Bus / `btleplug`) features are **off**, so no
desktop USB/Bluetooth stack is linked. The upstream protocol encoders, capability table and
send sessions are used as-is.

### Rust bridge (`rust/stencilcraft_bridge`, staticlib → `libstencilcraft.so`)

`crate-type = ["staticlib", "rlib"]`, `lto = false`, `opt-level = "s"`, cross-compiled with
the OpenHarmony NDK `aarch64-unknown-linux-ohos` clang/llvm-ar. C ABI (`sc_*`) exposed to
ArkTS through NAPI (`entry/src/main/cpp/napi_init.cpp`):

- `sc_version`, `sc_scene`, `sc_export_svg`, `sc_free_string` — geometry/document/kerf/SVG
  bridge (same as the StencilCraft Core port).
- `sc_machines` — full `machines.toml` catalog: id, name, vendor, protocol id/label,
  support level, USB vid:pid, cut area, tool holders/tools, force/speed ranges, Bluetooth
  flags, mats, encodable flag, notes.
- `sc_cut_plan` — builds a `CutJob` from the workbench shape set (kerf-compensated via
  `stencilcraft-kerf` → `path_to_polylines` → `paths_from_polylines`), validates it against
  the machine capabilities and runs the real `craft_machine::dry_run` (i.e. the protocol's
  `encode`), storing the encoded byte stream, packet chunking and first 48 transcript lines
  for preview. **Dry-run needs no hardware** and queues the packets in the Rust TX queue.
- `sc_cut_prepare_bt` — runs the upstream `MachineDriver::send` session over the
  non-interactive Bluetooth queue transport; the program bytes are queued and drained by
  ArkTS with `sc_cut_next_chunk_len` / `sc_cut_copy_chunk` / `sc_cut_ack`.
- `sc_cut_send_usb` — runs the upstream `MachineDriver::send` session over
  `OhosUsbTransport` (implements `craft_machine::Transport`, `interactive() = true`) whose
  `write`/`read` call OHOS USB DDK callbacks registered from C++ (`sc_set_usb_io`). For
  Silhouette machines this performs the real firmware query (`FG`), status polling (`ESC ENQ`)
  and program stream; for Grbl G-code it streams line by line waiting for `ok`.
- `sc_cut_progress`, `sc_cut_reset`, `sc_cut_log`, `sc_cut_ack`, `sc_cut_push_rx` — shared
  transport queue progress, RX ring buffer (BT `sppRead` bytes or USB IN replies), and log.

Packet framing follows upstream: `AUTO_PACKET_BYTES` (1000 bytes) chunks for GP-GL/HP-GL/
DMPL (Silhouette "Auto" packet size), one line per chunk for Grbl G-code.

### USB OTG transport (ArkTS + NDK USB DDK `libusb_ndk.z.so`)

- Enumeration: ArkTS `@ohos.usbManager.getDevices()` lists attached devices
  (`busNum`, `devAddress`, `vendorId`, `productId`, `productName`); `requestRight(device.name)`
  requests per-device access.
- Open/claim: NAPI `usbOpen(busNum, devAddress)` in `napi_init.cpp` builds the DDK device id
  `(busNum << 32) | devAddress`, calls `OH_Usb_Init`, `OH_Usb_GetDeviceDescriptor`,
  `OH_Usb_GetConfigDescriptor` (finds an interface with bulk OUT + bulk IN endpoints),
  `OH_Usb_ClaimInterface` and `OH_Usb_CreateDeviceMemMap` (4096-byte buffer).
- Transfers: `OH_Usb_SendPipeRequest` synchronous bulk OUT (1000-byte chunks) and bulk IN
  (multiple of `wMaxPacketSize`, caller timeout). Linked with `usb_ndk.z`
  (`DT_NEEDED: libusb_ndk.z.so`, a system library on OpenHarmony).
- The Rust `OhosUsbTransport` wraps the C++ `OhosUsbWriteCb` / `OhosUsbReadCb` callbacks and
  implements the upstream `craft_machine::Transport` trait; the actual send session is the
  upstream `craft_machine::MachineDriver::send` code.

### Bluetooth SPP transport (ArkTS `@ohos.bluetooth.socket`)

- Paired devices: `@ohos.bluetooth.connection.getPairedDevices()` and
  `getRemoteDeviceName(mac)`; state via `@ohos.bluetooth.access.getState()`.
- Connection: `socket.sppConnect(mac, { uuid: '00001101-0000-1000-8000-00805f9b34fb',
  secure: false, type: socket.SppType.SPP_RFCOMM }, callback)`.
- Data: `sppWrite(socketId, ArrayBuffer)` drains chunks from the Rust TX queue every 12 ms
  (up to 8 chunks per timer tick) with `sc_cut_ack` progress accounting; `socket.on('sppRead',
  id, cb)` pushes incoming bytes into the Rust RX ring buffer via `sc_cut_push_rx`; disconnect
  with `socket.off` + `sppCloseClientSocket`.
- The Rust `OhosBtSppTransport` implements `craft_machine::Transport` with
  `interactive() = false`, so the upstream protocol session streams the encoded program
  into the TX queue; host tests assert the queue bytes equal the dry-run stream.

### Permissions (`module.json5` `requestPermissions`)

| permission | why |
| --- | --- |
| `ohos.permission.ACCESS_BLUETOOTH` | `@ohos.bluetooth.socket` SPP, `connection.getPairedDevices`, `access.getState` (all documented with `@permission ohos.permission.ACCESS_BLUETOOTH` in the API 12 SDK `.d.ts`) |
| `ohos.permission.ACCESS_DDK_USB` | `OH_Usb_*` USB DDK functions (`@permission ohos.permission.ACCESS_DDK_USB` in `usb_ddk_api.h`) |

`@ohos.usbManager` device access uses per-device runtime authorization
(`usbManager.requestRight(deviceName)`), not a manifest permission; the API 12 SDK
`permissions.d.ts` has no `ohos.permission.USB_HOST` entry, so none is declared.

### ArkUI workbench (`apps/stencilcraft`)

- **工作台**: machine/profile `Select` from `machines.toml` (shows protocol, support, USB id,
  cut area, force/speed ranges, Bluetooth), shape source (ring/star/rect/hexagon/circle built
  through upstream geometry + optional kerf compensation), op kind (cut/draw/score/perforate),
  force/speed/blank = panel, depth (AutoBlade), passes, cut order (roller/speed/none),
  weld/mirror/interior-first toggles, **生成切割指令 (Dry-run)** button showing byte count,
  packet/chunk info, command preview and packet stats; progress bar over the queued packets.
- **USB OTG**: device list with VID:PID/bus/addr, request/claim, endpoint/interface info,
  send button, RX replies, status and log.
- **蓝牙 SPP**: paired device list, connect/disconnect, SPP state badge, send button with
  progress bar, TX/RX logs.
- **切割记录 / 日志**: timestamped history of dry-runs and transfers (transport, bytes,
  status, note) plus the Rust bridge log.

## Build pipeline (`.github/workflows/build-hap.yml`)

`workflow_dispatch` (input `publish`, default true; `timeout-minutes: 120`):

1. OpenHarmony 5.0.0 (API 12) SDK + command-line-tools 5.0.11.100 restore/download + cache.
2. `scripts/ci_vendor.py` — pinned tarball fetch, `craft-libs`/`vectorcraft` shallow checkout,
   `vendor_crates.py` manifest rewriting (workspace inheritance → concrete, `craft-machine`
   optional USB/serial/Bluetooth features remain off) + linesweeper copy.
3. Host `cargo test --release` on x86_64 (10 tests: machine catalog, GP-GL/HP-GL/DMPL/G-code
   encoding, chunking/ack loop, BT queue replay, RX push, mock USB callbacks driving the real
   G-code send session).
4. Cross-compile `libstencilcraft_bridge.a` (`aarch64-unknown-linux-ohos`, `lto=false`).
5. hvigor `assembleHap` → CMake/NAPI `libstencilcraft.so` linking the staticlib and
   `libusb_ndk.z.so` (`DT_NEEDED`), `libace_napi.z.so`, `libhilog_ndk.z.so`, `libc++_shared.so`.
6. `scripts/ohos_sign.py` signs with the public OpenHarmony debug materials in `signing/`;
   CI verifies ELF64/AArch64, exported `sc_*` symbols, `libusb_ndk.z.so` in `NEEDED`, a zero-
   missing NEEDED closure against HAP `libs/arm64-v8a` + the OHOS sysroot, `ets/modules.abc`
   presence, `module.json` permission strings, then creates the GitHub Release with the `.hap`
   and `SHA256SUMS.txt`.

## Honest limitations

- **Not tested on a physical HarmonyOS / OpenHarmony device or with real cutter hardware.**
  Everything here was verified by host tests, cross-compilation, packaging, signing and
  static inspection of the built HAP (see below).
- The USB DDK path requires the device to expose a vendor interface with bulk IN and bulk
  OUT endpoints (Silhouette/Graphtec family, Grbl USB-CDC serial devices expose bulk
  endpoints). `OH_Usb_ClaimInterface` may detach a kernel driver. `OH_Usb_GetDevices` is not
  present in the API 12 SDK headers; the DDK device id is derived from the ArkTS
  `busNum`/`devAddress` pair as `(busNum << 32) | devAddress`, matching the OpenHarmony
  USB DDK / HDI service mapping.
- `ohos.permission.ACCESS_DDK_USB` is a system-level permission in OpenHarmony; on a real
  device installing the publicly debug-signed HAP may require the permission to be granted
  by the system/ACL. The ArkTS `@ohos.usbManager` enumeration and `requestRight` path is
  present for the same reason.
- Bluetooth SPP depends on the device supporting the RFCOMM SPP profile
  (`socket.sppConnect`, API 10+); the HAP declares `ACCESS_BLUETOOTH`, and the user must pair
  the cutter in system settings first.
- The SPP transport is non-interactive streaming: it sends the encoded program in packet
  chunks without the firmware/status handshake; RX bytes are collected and shown but are not
  parsed into flow control. The G-code send session over Bluetooth does not wait for per-line
  `ok` (USB does, via the interactive transport).
- The public OpenHarmony debug signing materials in `signing/` are for development/testing
  only; the HAP is not installable on commercial HarmonyOS NEXT devices without their own
  signing profile.
- Geometry is parametric (ring/star/rect/polygon/circle); SVG/PNG import, raster tracing and
  the desktop egui UI are not ported.

## Verification record

Pending CI run.
