#include "napi/native_api.h"
#include <usb/usb_ddk_api.h>
#include <usb/usb_ddk_types.h>

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>

// C ABI exported by the Rust bridge crate (`stencilcraft-ohos-bridge`, staticlib):
// upstream stencilcraft-geom/-doc/-kerf/-tiling + craft-machine (craft-plotter, craft-gcode,
// craft-geom, craft-pathops) cutting protocol encoders and transport sessions.
extern "C" {
char *sc_version(void);
char *sc_scene(const char *body);
char *sc_export_svg(const char *body);
void sc_free_string(char *s);
char *sc_machines(void);
char *sc_cut_plan(const char *body);
char *sc_cut_progress(void);
char *sc_cut_reset(void);
char *sc_cut_log(const char *msg);
char *sc_cut_send_usb(void);
char *sc_cut_prepare_bt(void);
char *sc_cut_ack(int32_t written);
int32_t sc_cut_next_chunk_len(void);
int32_t sc_cut_copy_chunk(uint8_t *out, int32_t cap);
int32_t sc_cut_push_rx(const uint8_t *data, int32_t len);
void sc_set_usb_io(int32_t (*write_fn)(const uint8_t *, int32_t), int32_t (*read_fn)(uint8_t *, int32_t, int32_t));
int32_t sc_usb_io_ready(void);
}

namespace {

// ---------------------------------------------------------------------------
// OpenHarmony USB DDK (libusb_ndk.z.so): host bulk transport for cutters.
// Native deviceId = (busNum << 32) | devAddress (see OHOS USB DDK / HDI mapping).
// ---------------------------------------------------------------------------
constexpr size_t kMemMapBytes = 4096;
constexpr size_t kWriteChunk = 1000; // Silhouette "Auto" packet size, matches craft-machine AUTO_PACKET_BYTES
constexpr uint32_t kWriteTimeoutMs = 3000;

struct UsbState {
    bool inited = false;
    bool claimed = false;
    bool open = false;
    uint64_t deviceId = 0;
    uint64_t interfaceHandle = 0;
    uint8_t interfaceNumber = 0;
    uint8_t outEp = 0;
    uint8_t inEp = 0;
    uint16_t maxPacket = 64;
    uint16_t vid = 0;
    uint16_t pid = 0;
    UsbDeviceMemMap *mmap = nullptr;
};

UsbState g_usb;
std::mutex g_usb_mu;

std::string JsonEscape(const std::string &in) {
    std::string out;
    out.reserve(in.size() + 16);
    for (char c : in) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (static_cast<unsigned char>(c) < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned char>(c));
                    out += buf;
                } else {
                    out += c;
                }
        }
    }
    return out;
}

// Caller holds g_usb_mu.
std::string UsbJsonLocked(bool ok, const std::string &error) {
    char buf[512];
    std::snprintf(buf, sizeof(buf),
        "{\"ok\":%s,\"error\":\"%s\",\"open\":%s,\"device_id\":\"%llu\",\"interface\":%u,"
        "\"out_ep\":%u,\"in_ep\":%u,\"max_packet\":%u,\"vid\":%u,\"pid\":%u}",
        ok ? "true" : "false", JsonEscape(error).c_str(), g_usb.open ? "true" : "false",
        static_cast<unsigned long long>(g_usb.deviceId), static_cast<unsigned>(g_usb.interfaceNumber),
        static_cast<unsigned>(g_usb.outEp), static_cast<unsigned>(g_usb.inEp),
        static_cast<unsigned>(g_usb.maxPacket), static_cast<unsigned>(g_usb.vid), static_cast<unsigned>(g_usb.pid));
    return std::string(buf);
}

// Caller holds g_usb_mu.
void UsbCloseLocked(std::string &msg) {
    if (g_usb.mmap != nullptr) {
        OH_Usb_DestroyDeviceMemMap(g_usb.mmap);
        g_usb.mmap = nullptr;
    }
    if (g_usb.claimed) {
        int32_t ret = OH_Usb_ReleaseInterface(g_usb.interfaceHandle);
        if (ret != USB_DDK_SUCCESS) {
            msg = "OH_Usb_ReleaseInterface failed: " + std::to_string(ret);
        }
        g_usb.claimed = false;
    }
    if (g_usb.inited) {
        OH_Usb_Release();
        g_usb.inited = false;
    }
    g_usb.open = false;
    g_usb.interfaceHandle = 0;
}

int32_t FindBulkInterface(uint64_t deviceId, uint8_t *ifaceNum, uint8_t *outEp, uint8_t *inEp, uint16_t *maxPkt,
    std::string &err) {
    UsbDdkConfigDescriptor *config = nullptr;
    int32_t ret = OH_Usb_GetConfigDescriptor(deviceId, 0, &config);
    if (ret != USB_DDK_SUCCESS || config == nullptr) {
        err = "OH_Usb_GetConfigDescriptor failed: " + std::to_string(ret);
        return ret != USB_DDK_SUCCESS ? ret : USB_DDK_FAILED;
    }
    bool found = false;
    for (uint32_t i = 0; i < config->configDescriptor.bNumInterfaces && !found; ++i) {
        UsbDdkInterface &iface = config->interface[i];
        for (uint32_t s = 0; s < iface.numAltsetting && !found; ++s) {
            UsbDdkInterfaceDescriptor &idesc = iface.altsetting[s];
            uint8_t out = 0;
            uint8_t in = 0;
            uint16_t mp = 0;
            for (uint32_t e = 0; e < idesc.interfaceDescriptor.bNumEndpoints; ++e) {
                const UsbEndpointDescriptor &ep = idesc.endPoint[e].endpointDescriptor;
                bool isBulk = (ep.bmAttributes & 0x03) == 0x02; // USB_ENDPOINT_XFER_BULK
                if (!isBulk) {
                    continue;
                }
                if ((ep.bEndpointAddress & 0x80) != 0) {
                    if (in == 0) {
                        in = ep.bEndpointAddress;
                        mp = ep.wMaxPacketSize;
                    }
                } else if (out == 0) {
                    out = ep.bEndpointAddress;
                }
            }
            if (out != 0 && in != 0) {
                *ifaceNum = idesc.interfaceDescriptor.bInterfaceNumber;
                *outEp = out;
                *inEp = in;
                *maxPkt = mp != 0 ? mp : 64;
                found = true;
            }
        }
    }
    OH_Usb_FreeConfigDescriptor(config);
    if (!found) {
        err = "no interface with bulk OUT + bulk IN endpoints";
        return USB_DDK_FAILED;
    }
    return USB_DDK_SUCCESS;
}

std::string UsbOpen(int32_t busNum, int32_t devAddr, int32_t ifaceOverride) {
    std::lock_guard<std::mutex> lk(g_usb_mu);
    std::string ignored;
    if (g_usb.open || g_usb.claimed || g_usb.inited) {
        UsbCloseLocked(ignored);
    }
    g_usb = UsbState();
    uint64_t deviceId = (static_cast<uint64_t>(static_cast<uint32_t>(busNum) & 0xFFu) << 32) |
                        static_cast<uint64_t>(static_cast<uint32_t>(devAddr) & 0xFFu);
    g_usb.deviceId = deviceId;
    int32_t ret = OH_Usb_Init();
    if (ret != USB_DDK_SUCCESS) {
        return UsbJsonLocked(false, "OH_Usb_Init failed: " + std::to_string(ret) +
            " (requires ohos.permission.ACCESS_DDK_USB)");
    }
    g_usb.inited = true;
    UsbDeviceDescriptor desc;
    std::memset(&desc, 0, sizeof(desc));
    ret = OH_Usb_GetDeviceDescriptor(deviceId, &desc);
    if (ret != USB_DDK_SUCCESS) {
        std::string msg = "OH_Usb_GetDeviceDescriptor failed: " + std::to_string(ret) +
            " for deviceId " + std::to_string(deviceId);
        UsbCloseLocked(ignored);
        return UsbJsonLocked(false, msg);
    }
    g_usb.vid = desc.idVendor;
    g_usb.pid = desc.idProduct;
    uint8_t iface = 0;
    uint8_t out = 0;
    uint8_t in = 0;
    uint16_t mp = 64;
    std::string err;
    ret = FindBulkInterface(deviceId, &iface, &out, &in, &mp, err);
    if (ret != USB_DDK_SUCCESS) {
        UsbCloseLocked(ignored);
        return UsbJsonLocked(false, err);
    }
    if (ifaceOverride >= 0 && ifaceOverride <= 255) {
        iface = static_cast<uint8_t>(ifaceOverride);
    }
    uint64_t handle = 0;
    ret = OH_Usb_ClaimInterface(deviceId, iface, &handle);
    if (ret != USB_DDK_SUCCESS) {
        UsbCloseLocked(ignored);
        return UsbJsonLocked(false, "OH_Usb_ClaimInterface(interface " + std::to_string(iface) +
            ") failed: " + std::to_string(ret));
    }
    g_usb.claimed = true;
    g_usb.interfaceHandle = handle;
    g_usb.interfaceNumber = iface;
    g_usb.outEp = out;
    g_usb.inEp = in;
    g_usb.maxPacket = mp;
    UsbDeviceMemMap *mm = nullptr;
    ret = OH_Usb_CreateDeviceMemMap(deviceId, kMemMapBytes, &mm);
    if (ret != USB_DDK_SUCCESS || mm == nullptr) {
        UsbCloseLocked(ignored);
        return UsbJsonLocked(false, "OH_Usb_CreateDeviceMemMap failed: " + std::to_string(ret));
    }
    g_usb.mmap = mm;
    g_usb.open = true;
    return UsbJsonLocked(true, "");
}

// Synchronous bulk OUT through the DDK pipe. Returns bytes written or a negative USB DDK error.
int32_t UsbWriteRaw(const uint8_t *data, int32_t len) {
    if (data == nullptr || len <= 0) {
        return 0;
    }
    std::lock_guard<std::mutex> lk(g_usb_mu);
    if (!g_usb.open || g_usb.mmap == nullptr) {
        return USB_DDK_INVALID_OPERATION;
    }
    size_t total = 0;
    size_t want = static_cast<size_t>(len);
    while (total < want) {
        size_t n = std::min(kWriteChunk, want - total);
        std::memcpy(g_usb.mmap->address, data + total, n);
        g_usb.mmap->offset = 0;
        g_usb.mmap->bufferLength = static_cast<uint32_t>(n);
        g_usb.mmap->transferedLength = 0;
        UsbRequestPipe pipe;
        std::memset(&pipe, 0, sizeof(pipe));
        pipe.interfaceHandle = g_usb.interfaceHandle;
        pipe.timeout = kWriteTimeoutMs;
        pipe.endpoint = g_usb.outEp;
        int32_t ret = OH_Usb_SendPipeRequest(&pipe, g_usb.mmap);
        if (ret != USB_DDK_SUCCESS) {
            return ret < 0 ? ret : -ret;
        }
        size_t sent = g_usb.mmap->transferedLength;
        if (sent == 0 || sent > n) {
            break;
        }
        total += sent;
        if (sent < n) {
            break; // short transfer; report what actually went out
        }
    }
    return static_cast<int32_t>(total);
}

// Synchronous bulk IN through the DDK pipe with a millisecond timeout. Returns bytes read, or 0.
int32_t UsbReadRaw(uint8_t *buf, int32_t len, int32_t timeoutMs) {
    if (buf == nullptr || len <= 0) {
        return 0;
    }
    std::lock_guard<std::mutex> lk(g_usb_mu);
    if (!g_usb.open || g_usb.mmap == nullptr) {
        return 0;
    }
    size_t mp = g_usb.maxPacket != 0 ? g_usb.maxPacket : 64;
    if (mp > kMemMapBytes) {
        mp = kMemMapBytes;
    }
    size_t want = static_cast<size_t>(len);
    if (want > kMemMapBytes) {
        want = kMemMapBytes;
    }
    want = ((want + mp - 1) / mp) * mp; // DDK bulk reads use a multiple of wMaxPacketSize
    if (want > kMemMapBytes) {
        want = (kMemMapBytes / mp) * mp;
    }
    if (want == 0) {
        want = mp;
    }
    g_usb.mmap->offset = 0;
    g_usb.mmap->bufferLength = static_cast<uint32_t>(want);
    g_usb.mmap->transferedLength = 0;
    UsbRequestPipe pipe;
    std::memset(&pipe, 0, sizeof(pipe));
    pipe.interfaceHandle = g_usb.interfaceHandle;
    pipe.timeout = static_cast<uint32_t>(timeoutMs > 0 ? timeoutMs : 1000);
    pipe.endpoint = g_usb.inEp;
    int32_t ret = OH_Usb_SendPipeRequest(&pipe, g_usb.mmap);
    if (ret != USB_DDK_SUCCESS) {
        return 0; // timeout / no reply: the upstream session polls again
    }
    size_t got = g_usb.mmap->transferedLength;
    if (got > static_cast<size_t>(len)) {
        got = static_cast<size_t>(len);
    }
    if (got > 0) {
        std::memcpy(buf, g_usb.mmap->address, got);
    }
    return static_cast<int32_t>(got);
}

} // namespace

extern "C" int32_t OhosUsbWriteCb(const uint8_t *data, int32_t len) {
    return UsbWriteRaw(data, len);
}

extern "C" int32_t OhosUsbReadCb(uint8_t *buf, int32_t len, int32_t timeout_ms) {
    return UsbReadRaw(buf, len, timeout_ms);
}

// ---------------------------------------------------------------------------
// NAPI plumbing
// ---------------------------------------------------------------------------
static std::string ArgString(napi_env env, napi_value v) {
    size_t len = 0;
    if (napi_get_value_string_utf8(env, v, nullptr, 0, &len) != napi_ok) {
        return std::string();
    }
    std::string s(len, '\0');
    size_t copied = 0;
    napi_get_value_string_utf8(env, v, &s[0], len, &copied);
    s.resize(copied);
    return s;
}

static int32_t ArgInt32(napi_env env, napi_value v, int32_t fallback) {
    int32_t out = fallback;
    if (napi_get_value_int32(env, v, &out) != napi_ok) {
        return fallback;
    }
    return out;
}

static napi_value MakeString(napi_env env, const std::string &s) {
    napi_value out = nullptr;
    napi_create_string_utf8(env, s.c_str(), s.size(), &out);
    return out;
}

static napi_value TakeResult(napi_env env, char *raw) {
    std::string s = raw ? raw : "";
    if (raw) {
        sc_free_string(raw);
    }
    return MakeString(env, s);
}

// ---- upstream stencilcraft geometry/document bridge ----
static napi_value Version(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_version());
}

static napi_value Scene(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    std::string a0 = argc > 0 ? ArgString(env, args[0]) : std::string();
    return TakeResult(env, sc_scene(a0.c_str()));
}

static napi_value ExportSvg(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    std::string a0 = argc > 0 ? ArgString(env, args[0]) : std::string();
    return TakeResult(env, sc_export_svg(a0.c_str()));
}

// ---- craft-machine registry + cutting protocols ----
static napi_value Machines(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_machines());
}

static napi_value CutPlan(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    std::string a0 = argc > 0 ? ArgString(env, args[0]) : std::string();
    return TakeResult(env, sc_cut_plan(a0.c_str()));
}

static napi_value CutProgress(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_cut_progress());
}

static napi_value CutReset(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_cut_reset());
}

static napi_value CutLog(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    std::string a0 = argc > 0 ? ArgString(env, args[0]) : std::string();
    return TakeResult(env, sc_cut_log(a0.c_str()));
}

static napi_value CutSendUsb(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_cut_send_usb());
}

static napi_value CutPrepareBt(napi_env env, napi_callback_info info) {
    (void)info;
    return TakeResult(env, sc_cut_prepare_bt());
}

static napi_value CutAck(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    int32_t written = argc > 0 ? ArgInt32(env, args[0], 0) : 0;
    return TakeResult(env, sc_cut_ack(written));
}

static napi_value CutNextChunkLen(napi_env env, napi_callback_info info) {
    (void)info;
    napi_value out = nullptr;
    napi_create_int32(env, sc_cut_next_chunk_len(), &out);
    return out;
}

static napi_value CutNextChunk(napi_env env, napi_callback_info info) {
    (void)info;
    int32_t n = sc_cut_next_chunk_len();
    napi_value nullv = nullptr;
    napi_get_null(env, &nullv);
    if (n <= 0) {
        return nullv;
    }
    void *raw = nullptr;
    napi_value ab = nullptr;
    if (napi_create_arraybuffer(env, static_cast<size_t>(n), &raw, &ab) != napi_ok || raw == nullptr) {
        return nullv;
    }
    int32_t got = sc_cut_copy_chunk(static_cast<uint8_t *>(raw), n);
    if (got <= 0) {
        return nullv;
    }
    if (got != n) {
        void *raw2 = nullptr;
        napi_value ab2 = nullptr;
        if (napi_create_arraybuffer(env, static_cast<size_t>(got), &raw2, &ab2) != napi_ok || raw2 == nullptr) {
            return nullv;
        }
        std::memcpy(raw2, raw, static_cast<size_t>(got));
        return ab2;
    }
    return ab;
}

static napi_value CutPushRx(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    int32_t pushed = 0;
    if (argc > 0) {
        void *data = nullptr;
        size_t len = 0;
        if (napi_get_arraybuffer_info(env, args[0], &data, &len) == napi_ok && data != nullptr && len > 0) {
            pushed = sc_cut_push_rx(static_cast<const uint8_t *>(data), static_cast<int32_t>(len));
        }
    }
    napi_value out = nullptr;
    napi_create_int32(env, pushed, &out);
    return out;
}

// ---- OHOS USB DDK host functions ----
static napi_value UsbOpen(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value args[3] = {nullptr, nullptr, nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    int32_t busNum = argc > 0 ? ArgInt32(env, args[0], -1) : -1;
    int32_t devAddr = argc > 1 ? ArgInt32(env, args[1], -1) : -1;
    int32_t ifaceOverride = -1;
    if (argc > 2) {
        napi_valuetype t = napi_undefined;
        napi_typeof(env, args[2], &t);
        if (t == napi_number) {
            ifaceOverride = ArgInt32(env, args[2], -1);
        }
    }
    if (busNum < 0 || devAddr < 0) {
        return MakeString(env, "{\"ok\":false,\"error\":\"invalid busNum/devAddress\",\"open\":false}");
    }
    return MakeString(env, UsbOpen(busNum, devAddr, ifaceOverride));
}

static napi_value UsbClose(napi_env env, napi_callback_info info) {
    (void)info;
    std::lock_guard<std::mutex> lk(g_usb_mu);
    std::string msg;
    UsbCloseLocked(msg);
    g_usb = UsbState();
    return MakeString(env, "{\"ok\":true,\"error\":\"" + JsonEscape(msg) + "\",\"open\":false}");
}

static napi_value UsbStatus(napi_env env, napi_callback_info info) {
    (void)info;
    std::lock_guard<std::mutex> lk(g_usb_mu);
    return MakeString(env, UsbJsonLocked(g_usb.open, ""));
}

static napi_value UsbWrite(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = {nullptr};
    napi_get_cb_info(env, info, &argc, args, nullptr, nullptr);
    int32_t written = 0;
    if (argc > 0) {
        void *data = nullptr;
        size_t len = 0;
        if (napi_get_arraybuffer_info(env, args[0], &data, &len) == napi_ok && data != nullptr && len > 0) {
            written = UsbWriteRaw(static_cast<const uint8_t *>(data), static_cast<int32_t>(len));
        }
    }
    napi_value out = nullptr;
    napi_create_int32(env, written, &out);
    return out;
}

EXTERN_C_START
static napi_value Init(napi_env env, napi_value exports) {
    // Register the USB DDK byte callbacks for the Rust craft-machine Transport.
    sc_set_usb_io(OhosUsbWriteCb, OhosUsbReadCb);
    napi_property_descriptor desc[] = {
        {"version", nullptr, Version, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"scene", nullptr, Scene, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"exportSvg", nullptr, ExportSvg, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"machines", nullptr, Machines, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutPlan", nullptr, CutPlan, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutProgress", nullptr, CutProgress, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutReset", nullptr, CutReset, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutLog", nullptr, CutLog, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutSendUsb", nullptr, CutSendUsb, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutPrepareBt", nullptr, CutPrepareBt, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutAck", nullptr, CutAck, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutNextChunkLen", nullptr, CutNextChunkLen, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutNextChunk", nullptr, CutNextChunk, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"cutPushRx", nullptr, CutPushRx, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"usbOpen", nullptr, UsbOpen, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"usbClose", nullptr, UsbClose, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"usbStatus", nullptr, UsbStatus, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"usbWrite", nullptr, UsbWrite, nullptr, nullptr, nullptr, napi_default, nullptr},
    };
    napi_define_properties(env, exports, sizeof(desc) / sizeof(desc[0]), desc);
    return exports;
}
EXTERN_C_END

static napi_module stencilcraftModule = {
    .nm_version = 1,
    .nm_flags = 0,
    .nm_filename = nullptr,
    .nm_register_func = Init,
    .nm_modname = "stencilcraft",
    .nm_priv = ((void *)0),
    .reserved = {0},
};

extern "C" __attribute__((constructor)) void RegisterStencilcraftModule(void) {
    napi_module_register(&stencilcraftModule);
}
