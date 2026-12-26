# StencilCraft for OpenHarmony / HarmonyOS — USB OTG + Bluetooth SPP cutting transports

Native OpenHarmony (API 12 / OpenHarmony 5.0.0) ArkUI `.hap` port of
[storytold/stencilcraft](https://github.com/storytold/stencilcraft) **v0.1.1**
(commit `11e40181ab2faeaa18e273d09d1e03c352664a2e`) that adds **real USB OTG (USB DDK)**
and **Bluetooth SPP (RFCOMM)** cutting transports on top of the upstream cutter protocol
stack from [storytold/craft-libs](https://github.com/storytold/craft-libs)
(commit `875531c29b68d98190d976ccb577536f03c908c8`).

Release: [stencilcraft-v0.1.1-usb-bt-ohos](https://github.com/tzhazuma/stencilcraft-harmonyos/releases/tag/stencilcraft-v0.1.1-usb-bt-ohos)

- `stencilcraft-0.1.1-usb-bt-openharmony-arm64.hap` — 13,782,607 bytes,
  sha256 `b397067d866b6cc2515c12d35871734352de2a210251bf1419e40c1f17b7917e`
- `SHA256SUMS.txt` — format `sha256  filename` (see verification record below)

## What is inside

### Upstream code (vendored at build time on the GitHub runner)

`scripts/ci_vendor.py` downloads the pinned `stencilcraft` commit tarball
(`https://codeload.github.com/storytold/stencilcraft/tar.gz/11e40181ab2faeaa18e273d09d1e03c352664a2e`,
asserted against `apps.json`), checks out `craft-libs@875531c29b68d98190d976ccb577536f03c908c8` and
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
| `linesweeper` | craft-libs `vendor/linesweeper` (MIT OR Apache-2.0) | sweep-line boolean kernel, patched copy copied by `ci_vendor.py`, wired via `[patch.crates-io]` (its `kurbo`/`arrayvec`/`polycool`/`rustc-hash`/`smallvec` deps come from crates.io) |

`craft-machine` is built with its default features: the `usb` (`nusb`), `serial`
(`serialport`) and `bluetooth` (`bluer` Linux D-Bus / `btleplug`) features are **off**, so no
desktop USB/Bluetooth stack is linked. The upstream protocol encoders, capability table and
send sessions are used as-is (`craft-machine` stays unmodified apart from the manifest
rewrite that turns workspace inheritance into concrete paths).

### Rust bridge (`rust/stencilcraft_bridge`, staticlib → `libstencilcraft.so`)

`crate-type = ["staticlib", "rlib"]`, `lto = false`, `opt-level = "s"`, cross-compiled with
the OpenHarmony NDK `aarch64-unknown-linux-ohos` clang / llvm-ar (`CARGO_PROFILE_RELEASE_LTO=false`).
C ABI (`sc_*`) exposed to ArkTS through NAPI (`apps/stencilcraft/entry/src/main/cpp/napi_init.cpp`):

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
  non-interactive Bluetooth queue transport (`OhosBtSppTransport`, `interactive() = false`);
  the program bytes are queued and drained by ArkTS with `sc_cut_next_chunk_len` /
  `sc_cut_copy_chunk` / `sc_cut_ack`; the returned `stream_matches_plan` field confirms the
  queue equals the dry-run byte stream.
- `sc_cut_send_usb` — runs the upstream `MachineDriver::send` session over
  `OhosUsbTransport` (implements `craft_machine::Transport`, `interactive() = true`) whose
  `write`/`read` call OHOS USB DDK callbacks registered from C++ (`sc_set_usb_io`). For
  Silhouette machines this performs the real firmware query (`FG`), status polling (`ESC ENQ`)
  and program stream; for Grbl G-code it streams lines and waits for `ok` replies.
- `sc_cut_progress`, `sc_cut_reset`, `sc_cut_log`, `sc_cut_ack`, `sc_cut_push_rx` — shared
  transport queue progress, RX buffer (BT `sppRead` bytes or USB IN replies) and log.

Packet framing follows upstream: `AUTO_PACKET_BYTES` (1000 bytes) chunks for GP-GL/HP-GL/
DMPL (Silhouette "Auto" packet size), one line per chunk for Grbl G-code.

### USB OTG transport (ArkTS + NDK USB DDK `libusb_ndk.z.so`)

- Enumeration: ArkTS `@ohos.usbManager.getDevices()` lists attached devices (`busNum`,
  `devAddress`, `vendorId`, `productId`, `productName`); `requestRight(device.name)` requests
  per-device access.
- Open/claim: NAPI `usbOpen(busNum, devAddress)` in `napi_init.cpp` builds the DDK device id
  `(busNum << 32) | devAddress` (the mapping used by the OpenHarmony USB DDK / HDI service:
  `GET_BUS_NUM(devHandle) = devHandle >> 32`, `GET_DEV_NUM = devHandle & 0xFFFFFFFF`), then
  calls `OH_Usb_Init`, `OH_Usb_GetDeviceDescriptor`, `OH_Usb_GetConfigDescriptor` (picks an
  interface with bulk OUT + bulk IN endpoints), `OH_Usb_ClaimInterface` and
  `OH_Usb_CreateDeviceMemMap` (4096-byte buffer).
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
  id, cb)` pushes incoming bytes into the Rust RX buffer via `sc_cut_push_rx`; disconnect
  with `socket.off` + `sppCloseClientSocket`.

### Permissions (`entry/src/main/module.json5` `requestPermissions`)

| permission | why |
| --- | --- |
| `ohos.permission.ACCESS_BLUETOOTH` | `@ohos.bluetooth.socket` SPP, `connection.getPairedDevices`, `access.getState` (all documented with `@permission ohos.permission.ACCESS_BLUETOOTH` in the API 12 SDK `.d.ts`) |
| `ohos.permission.ACCESS_DDK_USB` | `OH_Usb_*` USB DDK functions (`@permission ohos.permission.ACCESS_DDK_USB` in the API 12 `usb_ddk_api.h`) |

`@ohos.usbManager` device access uses per-device runtime authorization
(`usbManager.requestRight(deviceName)`), not a manifest permission; the API 12 SDK
`permissions.d.ts` has no `ohos.permission.USB_HOST` entry, so none is declared.

### ArkUI workbench (`apps/stencilcraft/entry/src/main/ets/pages/Index.ets`)

- **工作台**: machine/profile `Select` from `machines.toml` (protocol, support, USB id, cut
  area, force/speed ranges, Bluetooth), shape source (ring/star/rect/hexagon/circle built
  through upstream geometry + optional kerf compensation), op kind (cut/draw/score/perforate),
  force/speed (blank = panel value), depth (AutoBlade), passes, cut order (roller/speed/none),
  weld/mirror/interior-first toggles, **生成切割指令 (Dry-run)** button showing byte count,
  packet/chunk info, command preview and stats; progress bar over the queued packets.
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
   optional USB/serial/Bluetooth features remain off) + patched `linesweeper` copy.
3. Host `cargo test --release` on x86_64 (9 tests: machine catalog, GP-GL/HP-GL/DMPL/G-code
   encoding, chunking/ack loop, BT queue replay, RX push, mock USB callbacks driving the real
   G-code send session).
4. Cross-compile `libstencilcraft_bridge.a` (`aarch64-unknown-linux-ohos`, `lto=false`).
5. hvigor `assembleHap` → CMake/NAPI `libstencilcraft.so` linking the staticlib and
   `libusb_ndk.z.so` (`DT_NEEDED`), `libace_napi.z.so`, `libhilog_ndk.z.so`, `libc++_shared.so`.
6. `scripts/ohos_sign.py` signs with the public OpenHarmony debug materials in `signing/`;
   CI verifies ELF64/AArch64, exported `sc_*` symbols, `libusb_ndk.z.so` in `NEEDED`, a
   zero-missing NEEDED closure against HAP `libs/arm64-v8a` + the OHOS sysroot,
   `ets/modules.abc` presence, `module.json` permission strings, then creates the GitHub
   Release with the `.hap` and `SHA256SUMS.txt`.

## Honest limitations

- **Not tested on a physical HarmonyOS / OpenHarmony device or with real cutter hardware.**
  Everything here was verified by host tests, cross-compilation, packaging, signing and
  static inspection of the built HAP (see below). The ArkTS UI compiles into the HAP
  (`ets/modules.abc`) but was not exercised at runtime.
- The USB DDK path requires the device to expose an interface with bulk IN and bulk OUT
  endpoints (Silhouette/Graphtec family; Grbl USB-CDC serial devices expose bulk endpoints).
  `OH_Usb_ClaimInterface` may detach a kernel driver. `OH_Usb_GetDevices` is not present in
  the API 12 SDK headers; the DDK device id is derived from the ArkTS `busNum`/`devAddress`
  pair as `(busNum << 32) | devAddress`, matching the OpenHarmony USB DDK / HDI service
  mapping.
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

## Verification record (Release `stencilcraft-v0.1.1-usb-bt-ohos`)

- GitHub Actions run: [51908967286](https://github.com/tzhazuma/stencilcraft-harmonyos/actions/runs/51908967286) — conclusion: **success**
  (toolchain setup → `ci_vendor.py` → host `cargo test --release` 9 passed → cross-compile →
  hvigor `assembleHap` → `ohos_sign.py` `verify-app success` → ELF/NEEDED checks → Release upload).
- Release: <https://github.com/tzhazuma/stencilcraft-harmonyos/releases/tag/stencilcraft-v0.1.1-usb-bt-ohos>
- `stencilcraft-0.1.1-usb-bt-openharmony-arm64.hap`
  - size: `13,782,607` bytes
  - SHA-256: `b397067d866b6cc2515c12d35871734352de2a210251bf1419e40c1f17b7917e`
  - GitHub API asset `digest`: `sha256:b397067d866b6cc2515c12d35871734352de2a210251bf1419e40c1f17b7917e` (matches)
- `SHA256SUMS.txt` — 114 bytes, sha256 `7a17f50edb60115e2b22f9a72f28f9259b127214ff2b2be1955c5256ed43143d`:

  ```
  b397067d866b6cc2515c12d35871734352de2a210251bf1419e40c1f17b7917e  stencilcraft-0.1.1-usb-bt-openharmony-arm64.hap
  ```

- Independent local verification after downloading the release assets into a fresh directory
  (through the local proxy URL `https://github.com/tzhazuma/stencilcraft-harmonyos/releases/download/stencilcraft-v0.1.1-usb-bt-ohos/...`):
  - `sha256sum -c SHA256SUMS.txt` → `OK`; local SHA-256 == GitHub API digest == SHA256SUMS.txt.
  - Local `hap-sign-tool.jar verify-app` (Java 21, local OpenHarmony 5.0.0 SDK
    `/home/azuma/harmonyos/sdk5.0/unpacked/toolchains/toolchains/lib/hap-sign-tool.jar`) →
    `verify-app success` (`Digest verify result: true, DigestAlgorithm: SHA-256`).
  - HAP contains `ets/modules.abc`, `libs/arm64-v8a/libstencilcraft.so` (12,060,976 bytes) and
    `libs/arm64-v8a/libc++_shared.so`.
  - `libstencilcraft.so`: ELF64 AArch64; 17 exported `sc_*` C ABI symbols (`sc_version`,
    `sc_machines`, `sc_cut_plan`, `sc_cut_progress`, `sc_cut_send_usb`, `sc_cut_prepare_bt`,
    `sc_cut_ack`, `sc_cut_next_chunk_len`, `sc_cut_copy_chunk`, `sc_cut_push_rx`,
    `sc_set_usb_io`, `sc_usb_io_ready`, `sc_cut_reset`, `sc_cut_log`, `sc_scene`,
    `sc_export_svg`, `sc_free_string`).
  - `NEEDED`: `libace_napi.z.so`, `libhilog_ndk.z.so`, `libc++_shared.so`, `libusb_ndk.z.so`,
    `libc.so`. Undefined dynamic imports include `OH_Usb_Init`, `OH_Usb_GetDeviceDescriptor`,
    `OH_Usb_GetConfigDescriptor`, `OH_Usb_ClaimInterface`, `OH_Usb_CreateDeviceMemMap`,
    `OH_Usb_SendPipeRequest`, `OH_Usb_DestroyDeviceMemMap`, `OH_Usb_ReleaseInterface`,
    `OH_Usb_FreeConfigDescriptor`, `OH_Usb_Release`.
  - NEEDED closure: 0 missing against HAP `libs/arm64-v8a` + OpenHarmony 5.0.0 sysroot
    `aarch64-linux-ohos` libraries.
  - `module.json`: bundle `org.tzhazuma.stencilcraft.ohos`, versionName `0.1.1` (versionCode
    110), permissions `ohos.permission.ACCESS_BLUETOOTH` and `ohos.permission.ACCESS_DDK_USB`.
- Host `cargo test --release` (x86_64, 9 passed):
  `version_reports_pinned_commit_and_machine_crates`, `machines_lists_catalog_with_protocols`,
  `gpgl_plan_encodes_cameo_job_and_queues_packets`, `gcode_plan_encodes_and_chunks_per_line`,
  `rejects_unknown_machine_unsupported_protocol_and_bad_force`, `hpgl_and_dmpl_plans_encode`,
  `bt_queue_session_replays_plan_bytes_in_packets`, `rx_push_updates_progress_and_ack_failure_is_reported`,
  `usb_callbacks_drive_real_gcode_send_session_and_bt_prepare_works`.
