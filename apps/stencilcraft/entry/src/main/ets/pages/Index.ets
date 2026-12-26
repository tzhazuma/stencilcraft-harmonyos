import sc from 'libstencilcraft.so';
import usbManager from '@ohos.usbManager';
import socket from '@ohos.bluetooth.socket';
import connection from '@ohos.bluetooth.connection';
import access from '@ohos.bluetooth.access';
import { BusinessError } from '@ohos.base';

interface VersionInfo {
  ok: boolean;
  bridge: string;
  version: string;
  upstream_tag: string;
  upstream_commit: string;
  crates: string[];
}

interface MachineRange {
  min: number;
  max: number;
  unit: string;
}

interface MachineInfo {
  id: string;
  name: string;
  vendor: string;
  protocol: string;
  protocol_label: string;
  support: string;
  usb: string | null;
  cut_width_mm: number | null;
  cut_length_mm: number | null;
  tool_holders: number | null;
  tools: string[];
  force: MachineRange | null;
  speed: MachineRange | null;
  bluetooth: boolean | null;
  bluetooth_classic: boolean;
  mats: string[];
  encodable: boolean;
  notes: string;
}

interface MachinesResp {
  ok: boolean;
  error: string;
  count: number;
  machines: MachineInfo[];
  usb_vendors: number[];
  auto_packet_bytes: number;
}

interface ShapeSpecRow {
  kind: string;
  x: number;
  y: number;
  w: number;
  h: number;
  rot: number;
  sides: number;
  inner: number;
  thickness: number;
}

interface CutPlanRequest {
  machine: string;
  board_w: number;
  board_h: number;
  shapes: ShapeSpecRow[];
  kerf_mm: number;
  op: string;
  passes: number;
  order: string;
  weld: boolean;
  mirror: boolean;
  interior_first: boolean;
  media_w: number;
  media_l: number;
  force?: number;
  speed?: number;
  depth?: number;
}

interface CutStats {
  operations: number;
  paths: number;
  polylines: number;
  points: number;
}

interface CutPlanResp {
  ok: boolean;
  error: string;
  machine: string;
  machine_name: string;
  protocol: string;
  protocol_label: string;
  bytes: number;
  chunk_size: number;
  chunks: number;
  commands: number;
  lines: number;
  framing: string;
  preview: string;
  queued: boolean;
  stats: CutStats;
  bbox_mm: number[] | null;
}

interface CutProgress {
  ok: boolean;
  error: string;
  machine: string;
  protocol: string;
  transport: string;
  total_bytes: number;
  sent_bytes: number;
  remaining_bytes: number;
  chunk_size: number;
  chunks_total: number;
  chunks_done: number;
  pending_chunk_bytes: number;
  done: boolean;
  rx_len: number;
  rx_text: string;
  report: string;
  log: string[];
}

interface CutSendResp {
  ok: boolean;
  error: string;
  transport: string;
  machine: string;
  protocol: string;
  bytes: number;
  version: string | null;
  events: string[];
  total_bytes: number;
  chunks: number;
  chunk_size: number;
  stream_matches_plan: boolean;
}

interface UsbDevRow {
  name: string;
  vendorId: number;
  productId: number;
  busNum: number;
  devAddress: number;
  productName: string;
  manufacturerName: string;
  serial: string;
}

interface UsbOpenResp {
  ok: boolean;
  error: string;
  open: boolean;
  device_id?: string;
  interface?: number;
  out_ep?: number;
  in_ep?: number;
  max_packet?: number;
  vid?: number;
  pid?: number;
}

interface BtDevRow {
  mac: string;
  name: string;
}

interface HistoryRow {
  id: number;
  time: string;
  transport: string;
  bytes: number;
  status: string;
  note: string;
}

const SPP_UUID: string = '00001101-0000-1000-8000-00805f9b34fb';

@Entry
@Component
struct Index {
  @State versionLine: string = '';
  @State statusLine: string = 'ready';
  @State tab: number = 0;

  // workbench: machine + protocol
  @State machines: MachineInfo[] = [];
  @State machineIdx: number = 0;
  @State machineId: string = 'cameo-4-pro';

  // workbench: geometry + cut settings
  @State shapeKind: string = 'ring';
  @State boardW: number = 200;
  @State boardH: number = 150;
  @State shapeSize: number = 60;
  @State shapeSides: number = 5;
  @State shapeInner: number = 0.45;
  @State shapeThick: number = 9;
  @State shapeRot: number = 0;
  @State kerfMm: number = 0.4;
  @State opKind: string = 'cut';
  @State forceText: string = '10';
  @State speedText: string = '5';
  @State passes: number = 1;
  @State depthText: string = '';
  @State orderIdx: number = 0;
  @State weld: boolean = false;
  @State mirror: boolean = false;
  @State interiorFirst: boolean = true;

  // workbench: dry-run result
  @State planStatus: string = '尚未生成';
  @State planError: string = '';
  @State preview: string = '';
  @State planBytes: number = 0;
  @State planChunks: number = 0;
  @State planChunkSize: number = 0;
  @State planInfo: string = '';

  // shared Rust queue / transport state
  @State qTotal: number = 0;
  @State qSent: number = 0;
  @State qChunksDone: number = 0;
  @State qChunksTotal: number = 0;
  @State qDone: boolean = false;
  @State qTransport: string = '';
  @State qRx: string = '';
  @State qLog: string = '';
  @State qError: string = '';
  @State qChunkSize: number = 0;
  @State qMachine: string = '';
  @State qProtocol: string = '';

  // USB OTG tab
  @State usbDevices: UsbDevRow[] = [];
  @State usbIdx: number = 0;
  @State usbStatus: string = '未连接';
  @State usbEndpointInfo: string = '';
  @State usbOpen: boolean = false;
  @State usbBusy: boolean = false;
  @State usbResult: string = '';

  // Bluetooth SPP tab
  @State btDevices: BtDevRow[] = [];
  @State btIdx: number = 0;
  @State btState: string = '未连接';
  @State btConnected: boolean = false;
  @State btSocketId: number = -1;
  @State btSending: boolean = false;
  @State btSentChunks: number = 0;
  @State btTotalChunks: number = 0;
  @State btBluetoothOn: boolean = false;
  @State btResult: string = '';

  // history
  @State history: HistoryRow[] = [];
  private historySeq: number = 0;
  private timerId: number = -1;
  private lastProgress: CutProgress | null = null;

  aboutToAppear(): void {
    try {
      const v: VersionInfo = JSON.parse(sc.version() as string) as VersionInfo;
      this.versionLine = v.bridge + ' ' + v.version + ' · upstream ' + v.upstream_tag + ' @ ' + v.upstream_commit.substring(0, 10) + ' · ' + v.crates.join(', ');
    } catch (err) {
      this.versionLine = 'version query failed';
    }
    this.loadMachines();
    this.refreshProgress();
  }

  aboutToDisappear(): void {
    this.stopBtTimer();
    if (this.btSocketId >= 0) {
      try {
        socket.off('sppRead', this.btSocketId);
      } catch (err) {
        this.btResult = '';
      }
      try {
        socket.sppCloseClientSocket(this.btSocketId);
      } catch (err) {
        this.btResult = '';
      }
      this.btSocketId = -1;
    }
    if (this.usbOpen) {
      sc.usbClose();
      this.usbOpen = false;
    }
  }

  // ------------------------------------------------------------------ helpers

  private pad2(v: number): string {
    return v < 10 ? '0' + v.toString() : v.toString();
  }

  private now(): string {
    const d: Date = new Date();
    return this.pad2(d.getHours()) + ':' + this.pad2(d.getMinutes()) + ':' + this.pad2(d.getSeconds());
  }

  private hex4(v: number): string {
    let h: string = v.toString(16);
    while (h.length < 4) {
      h = '0' + h;
    }
    return h;
  }

  private hex2(v: number): string {
    let h: string = v.toString(16);
    while (h.length < 2) {
      h = '0' + h;
    }
    return h;
  }

  private addHistory(transport: string, bytes: number, status: string, note: string): void {
    this.historySeq = this.historySeq + 1;
    const row: HistoryRow = {
      id: this.historySeq,
      time: this.now(),
      transport: transport,
      bytes: bytes,
      status: status,
      note: note
    };
    const next: HistoryRow[] = [row];
    for (let i = 0; i < this.history.length && i < 29; i++) {
      next.push(this.history[i]);
    }
    this.history = next;
  }

  private applyProgress(p: CutProgress): void {
    this.lastProgress = p;
    this.qTotal = p.total_bytes;
    this.qSent = p.sent_bytes;
    this.qChunksDone = p.chunks_done;
    this.qChunksTotal = p.chunks_total;
    this.qDone = p.done;
    this.qTransport = p.transport;
    this.qError = p.error;
    this.qChunkSize = p.chunk_size;
    this.qMachine = p.machine;
    this.qProtocol = p.protocol;
    let rx: string = p.rx_text;
    if (rx.length > 600) {
      rx = rx.substring(rx.length - 600);
    }
    this.qRx = rx;
    let lg: string = '';
    const start: number = p.log.length > 14 ? p.log.length - 14 : 0;
    for (let i = start; i < p.log.length; i++) {
      lg = lg + p.log[i] + '\n';
    }
    this.qLog = lg;
  }

  private refreshProgress(): void {
    try {
      const p: CutProgress = JSON.parse(sc.cutProgress() as string) as CutProgress;
      this.applyProgress(p);
    } catch (err) {
      this.qError = 'progress query failed';
    }
  }

  // ------------------------------------------------------------------ machines

  private loadMachines(): void {
    try {
      const r: MachinesResp = JSON.parse(sc.machines() as string) as MachinesResp;
      if (!r.ok) {
        this.statusLine = 'machine catalog error: ' + r.error;
        return;
      }
      this.machines = r.machines;
      let found: number = -1;
      for (let i = 0; i < r.machines.length; i++) {
        if (r.machines[i].id === 'cameo-4-pro') {
          found = i;
          break;
        }
      }
      if (found < 0) {
        for (let i = 0; i < r.machines.length; i++) {
          if (r.machines[i].encodable) {
            found = i;
            break;
          }
        }
      }
      if (found < 0) {
        found = 0;
      }
      this.machineIdx = found;
      if (r.machines.length > 0) {
        this.machineId = r.machines[found].id;
        this.applyMachineDefaults();
      }
      this.statusLine = 'craft-machine 机型表: ' + r.count + ' 台 · 自动包大小 ' + r.auto_packet_bytes + ' 字节';
    } catch (err) {
      this.statusLine = 'machine catalog call failed';
    }
  }

  private selectMachine(index: number): void {
    if (index < 0 || index >= this.machines.length) {
      return;
    }
    this.machineIdx = index;
    this.machineId = this.machines[index].id;
    this.applyMachineDefaults();
  }

  private applyMachineDefaults(): void {
    if (this.machineIdx < 0 || this.machineIdx >= this.machines.length) {
      return;
    }
    const m: MachineInfo = this.machines[this.machineIdx];
    const fr: MachineRange | null = m.force;
    if (fr !== null) {
      const fv: number = fr.max >= 500 ? Math.min(800, fr.max) : Math.min(10, fr.max);
      this.forceText = Math.max(fr.min, fv).toString();
    } else {
      this.forceText = '';
    }
    const sr: MachineRange | null = m.speed;
    if (sr !== null) {
      const sv: number = sr.max >= 500 ? Math.min(1200, sr.max) : Math.min(5, sr.max);
      this.speedText = Math.max(sr.min, sv).toString();
    } else {
      this.speedText = '';
    }
  }

  private machineOptions(): SelectOption[] {
    const out: SelectOption[] = [];
    for (let i = 0; i < this.machines.length; i++) {
      const m: MachineInfo = this.machines[i];
      const o: SelectOption = { value: m.name + ' · ' + m.protocol_label };
      out.push(o);
    }
    return out;
  }

  private machineLabel(): string {
    if (this.machineIdx >= 0 && this.machineIdx < this.machines.length) {
      return this.machines[this.machineIdx].name;
    }
    return '选择机型';
  }

  private machineInfoLine(): string {
    if (this.machineIdx < 0 || this.machineIdx >= this.machines.length) {
      return '';
    }
    const m: MachineInfo = this.machines[this.machineIdx];
    let s: string = 'id ' + m.id + ' · ' + m.vendor + ' · 协议 ' + m.protocol_label + ' [' + m.protocol + '] · support ' + m.support;
    if (m.usb !== null) {
      s = s + ' · USB ' + m.usb;
    }
    if (m.cut_width_mm !== null && m.cut_length_mm !== null) {
      s = s + ' · 切割区 ' + m.cut_width_mm.toFixed(0) + '×' + m.cut_length_mm.toFixed(0) + ' mm';
    }
    if (m.force !== null) {
      s = s + ' · force ' + m.force.min + '..' + m.force.max + ' ' + m.force.unit;
    }
    if (m.speed !== null) {
      s = s + ' · speed ' + m.speed.min + '..' + m.speed.max + ' ' + m.speed.unit;
    }
    s = s + ' · 蓝牙 ' + (m.bluetooth_classic ? '经典 SPP/SPP 可用' : (m.bluetooth === true ? 'BLE' : '无'));
    if (!m.encodable) {
      s = s + ' · 该机型不编码，仅可导出 SVG/DXF';
    }
    return s;
  }

  // ------------------------------------------------------------------ geometry

  private mkShape(kind: string, x: number, y: number, w: number, h: number, rot: number, sides: number, inner: number, thickness: number): ShapeSpecRow {
    const s: ShapeSpecRow = {
      kind: kind, x: x, y: y, w: w, h: h, rot: rot, sides: sides, inner: inner, thickness: thickness
    };
    return s;
  }

  private buildShapes(): ShapeSpecRow[] {
    const w: number = this.boardW;
    const h: number = this.boardH;
    const k: string = this.shapeKind;
    const s1: number = Math.min(w * 0.36, h * 0.48) * (this.shapeSize / 60);
    const s2: number = s1 * 0.62;
    const h1: number = k === 'rect' ? s1 * 0.72 : s1;
    const h2: number = k === 'rect' ? s2 * 0.72 : s2;
    const out: ShapeSpecRow[] = [];
    out.push(this.mkShape(k, w * 0.33, h * 0.45, s1, h1, this.shapeRot, Math.round(this.shapeSides), this.shapeInner, this.shapeThick));
    out.push(this.mkShape(k, w * 0.72, h * 0.70, s2, h2, this.shapeRot + 20, Math.round(this.shapeSides), this.shapeInner, this.shapeThick * 0.7));
    return out;
  }

  private orderValue(): string {
    if (this.orderIdx === 1) {
      return 'speed';
    }
    if (this.orderIdx === 2) {
      return 'none';
    }
    return 'roller';
  }

  // ------------------------------------------------------------------ dry run

  private runDryRun(): void {
    if (this.machines.length === 0) {
      this.planStatus = '机型表为空';
      return;
    }
    const req: CutPlanRequest = {
      machine: this.machineId,
      board_w: this.boardW,
      board_h: this.boardH,
      shapes: this.buildShapes(),
      kerf_mm: this.kerfMm,
      op: this.opKind,
      passes: Math.round(this.passes),
      order: this.orderValue(),
      weld: this.weld,
      mirror: this.mirror,
      interior_first: this.interiorFirst,
      media_w: this.boardW,
      media_l: this.boardH
    };
    const fTxt: string = this.forceText.trim();
    if (fTxt.length > 0) {
      const f: number = parseInt(fTxt);
      if (!isNaN(f)) {
        req.force = f;
      }
    }
    const sTxt: string = this.speedText.trim();
    if (sTxt.length > 0) {
      const sv: number = parseInt(sTxt);
      if (!isNaN(sv)) {
        req.speed = sv;
      }
    }
    const dTxt: string = this.depthText.trim();
    if (dTxt.length > 0) {
      const dv: number = parseInt(dTxt);
      if (!isNaN(dv)) {
        req.depth = dv;
      }
    }
    try {
      const resp: CutPlanResp = JSON.parse(sc.cutPlan(JSON.stringify(req)) as string) as CutPlanResp;
      if (!resp.ok) {
        this.planStatus = '生成失败';
        this.planError = resp.error;
        this.preview = '';
        this.planInfo = '';
        this.addHistory('dry-run', 0, 'error', resp.error);
        this.refreshProgress();
        return;
      }
      this.planStatus = '已编码并排队 (dry-run)';
      this.planError = '';
      this.planBytes = resp.bytes;
      this.planChunks = resp.chunks;
      this.planChunkSize = resp.chunk_size;
      this.preview = resp.preview.length > 1800 ? resp.preview.substring(0, 1800) : resp.preview;
      let info: string = resp.machine_name + ' (' + resp.protocol + ') · ' + resp.bytes + ' 字节 / ' + resp.chunks + ' 包 (chunk ' + resp.chunk_size + ') · ' + resp.commands + ' 条指令 · framing ' + resp.framing;
      info = info + '\npaths ' + resp.stats.paths + ' · polylines ' + resp.stats.polylines + ' · points ' + resp.stats.points;
      const bb: number[] | null = resp.bbox_mm;
      if (bb !== null && bb.length === 4) {
        info = info + ' · bbox ' + bb[0].toFixed(1) + ',' + bb[1].toFixed(1) + ' → ' + bb[2].toFixed(1) + ',' + bb[3].toFixed(1) + ' mm';
      }
      this.planInfo = info;
      this.addHistory('dry-run', resp.bytes, 'queued', resp.protocol + ' · ' + resp.chunks + ' 包');
      this.statusLine = 'dry-run: ' + resp.machine + ' ' + resp.protocol + ' → ' + resp.bytes + ' 字节';
      this.refreshProgress();
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.planStatus = '调用异常';
      this.planError = 'native cutPlan failed: ' + e.message;
    }
  }

  private clearQueue(): void {
    try {
      const p: CutProgress = JSON.parse(sc.cutReset() as string) as CutProgress;
      this.applyProgress(p);
      this.planStatus = '队列已清空';
      this.planInfo = '';
      this.preview = '';
      this.planBytes = 0;
      this.planChunks = 0;
    } catch (err) {
      this.planError = 'reset failed';
    }
  }

  private appendUiLog(msg: string): void {
    try {
      const p: CutProgress = JSON.parse(sc.cutLog(msg) as string) as CutProgress;
      this.applyProgress(p);
    } catch (err) {
      this.qError = 'log failed';
    }
  }

  // ------------------------------------------------------------------ USB OTG

  private refreshUsb(): void {
    try {
      const list: usbManager.USBDevice[] = usbManager.getDevices();
      const rows: UsbDevRow[] = [];
      for (let i = 0; i < list.length; i++) {
        const d: usbManager.USBDevice = list[i];
        const row: UsbDevRow = {
          name: d.name,
          vendorId: d.vendorId,
          productId: d.productId,
          busNum: d.busNum,
          devAddress: d.devAddress,
          productName: d.productName,
          manufacturerName: d.manufacturerName,
          serial: d.serial
        };
        rows.push(row);
      }
      this.usbDevices = rows;
      if (this.usbIdx >= rows.length) {
        this.usbIdx = 0;
      }
      if (!this.usbOpen) {
        this.usbStatus = rows.length > 0 ? ('发现 ' + rows.length + ' 个 USB 设备') : '未发现 USB 设备';
      }
      this.statusLine = 'USB 主机设备: ' + rows.length;
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.usbStatus = 'USB 枚举失败: ' + e.code + ' ' + e.message;
    }
  }

  private async usbConnect(): Promise<void> {
    if (this.usbDevices.length === 0) {
      this.usbStatus = '没有 USB 设备，请插入 OTG 转接器后刷新';
      return;
    }
    const dev: UsbDevRow = this.usbDevices[this.usbIdx];
    this.usbBusy = true;
    this.usbResult = '请求 USB 访问权限…';
    let granted: boolean = false;
    try {
      granted = usbManager.hasRight(dev.name);
      if (!granted) {
        granted = await usbManager.requestRight(dev.name);
      }
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.usbBusy = false;
      this.usbStatus = '权限请求失败';
      this.usbResult = 'requestRight failed: ' + e.code + ' ' + e.message;
      this.addHistory('usb-open', 0, 'error', e.message);
      return;
    }
    if (!granted) {
      this.usbBusy = false;
      this.usbStatus = '权限被拒绝';
      this.usbResult = '用户拒绝了 ' + dev.productName + ' 的 USB 访问权限';
      this.addHistory('usb-open', 0, 'error', 'permission denied');
      return;
    }
    this.doUsbOpen(dev);
    this.usbBusy = false;
  }

  private doUsbOpen(dev: UsbDevRow): void {
    try {
      const raw: string = sc.usbOpen(dev.busNum, dev.devAddress) as string;
      const r: UsbOpenResp = JSON.parse(raw) as UsbOpenResp;
      if (!r.ok) {
        this.usbOpen = false;
        this.usbStatus = '打开失败';
        this.usbEndpointInfo = '';
        this.usbResult = r.error;
        this.addHistory('usb-open', 0, 'error', r.error);
        return;
      }
      this.usbOpen = true;
      this.usbStatus = '已连接 / Interface claimed';
      const vid: number = r.vid !== undefined ? r.vid : 0;
      const pid: number = r.pid !== undefined ? r.pid : 0;
      const iface: number = r.interface !== undefined ? r.interface : 0;
      const outEp: number = r.out_ep !== undefined ? r.out_ep : 0;
      const inEp: number = r.in_ep !== undefined ? r.in_ep : 0;
      const mp: number = r.max_packet !== undefined ? r.max_packet : 0;
      const did: string = r.device_id !== undefined ? r.device_id : '0';
      this.usbEndpointInfo = 'VID:PID ' + this.hex4(vid) + ':' + this.hex4(pid) + ' · interface ' + iface.toString() + ' · bulk OUT 0x' + this.hex2(outEp) + ' · bulk IN 0x' + this.hex2(inEp) + ' · wMaxPacketSize ' + mp.toString() + ' · deviceId ' + did;
      this.usbResult = 'OH_Usb_Init / OH_Usb_GetDeviceDescriptor / OH_Usb_ClaimInterface / OH_Usb_CreateDeviceMemMap 成功';
      this.addHistory('usb-open', 0, 'ok', this.usbEndpointInfo);
      this.statusLine = 'USB OTG 已声明接口，可发送切割任务';
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.usbOpen = false;
      this.usbStatus = '打开异常';
      this.usbResult = 'usbOpen failed: ' + e.message;
    }
  }

  private usbDisconnect(): void {
    try {
      sc.usbClose();
    } catch (err) {
      this.usbResult = '';
    }
    this.usbOpen = false;
    this.usbStatus = '未连接';
    this.usbEndpointInfo = '';
    this.usbResult = '已释放 USB 接口与 DDK';
    this.addHistory('usb-close', 0, 'ok', 'interface released');
  }

  private usbSend(): void {
    if (!this.usbOpen) {
      this.usbResult = '请先请求连接 / Claim Interface';
      return;
    }
    this.usbBusy = true;
    this.usbResult = '通过 USB OTG 发送切割任务中 (同步 OH_Usb_SendPipeRequest 会话)…';
    try {
      const resp: CutSendResp = JSON.parse(sc.cutSendUsb() as string) as CutSendResp;
      if (resp.ok) {
        let ver: string = '';
        if (resp.version !== null && resp.version.length > 0) {
          ver = ' · firmware ' + resp.version;
        }
        this.usbResult = 'USB OTG 发送完成: ' + resp.bytes.toString() + ' 字节' + ver + '\n事件: ' + resp.events.join('; ');
        this.addHistory('usb-otg', resp.bytes, 'ok', resp.machine + ' · ' + resp.protocol + (ver.length > 0 ? ver : ''));
        this.statusLine = 'USB OTG 发送完成 ' + resp.bytes.toString() + ' 字节';
      } else {
        this.usbResult = 'USB 发送失败: ' + resp.error + '\n事件: ' + resp.events.join('; ');
        this.addHistory('usb-otg', 0, 'error', resp.error);
        this.statusLine = 'USB OTG 发送失败';
      }
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.usbResult = 'usb send exception: ' + e.message;
      this.addHistory('usb-otg', 0, 'error', e.message);
    }
    this.usbBusy = false;
    this.refreshProgress();
  }

  // ------------------------------------------------------------------ Bluetooth SPP

  private refreshBt(): void {
    try {
      const st: access.BluetoothState = access.getState();
      this.btBluetoothOn = st === access.BluetoothState.STATE_ON;
      const macs: string[] = connection.getPairedDevices();
      const rows: BtDevRow[] = [];
      for (let i = 0; i < macs.length; i++) {
        let nm: string = '';
        try {
          nm = connection.getRemoteDeviceName(macs[i]);
        } catch (err) {
          nm = '';
        }
        const row: BtDevRow = { mac: macs[i], name: nm.length > 0 ? nm : '(未命名设备)' };
        rows.push(row);
      }
      this.btDevices = rows;
      if (this.btIdx >= rows.length) {
        this.btIdx = 0;
      }
      if (!this.btConnected) {
        this.btResult = '蓝牙' + (this.btBluetoothOn ? '已开启' : '未开启') + ' · 已配对设备 ' + rows.length.toString() + ' 台';
      }
      this.statusLine = '蓝牙: ' + (this.btBluetoothOn ? 'ON' : 'OFF') + ' · paired ' + rows.length;
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.btResult = '蓝牙枚举失败: ' + e.code + ' ' + e.message + ' (需要 ohos.permission.ACCESS_BLUETOOTH)';
    }
  }

  private btConnect(): void {
    if (this.btDevices.length === 0) {
      this.btResult = '没有已配对的蓝牙设备，请先在系统设置中配对';
      return;
    }
    if (!this.btBluetoothOn) {
      this.btResult = '蓝牙未开启';
      return;
    }
    if (this.btConnected && this.btSocketId >= 0) {
      this.btResult = 'SPP 已连接 (socket #' + this.btSocketId.toString() + ')';
      return;
    }
    const dev: BtDevRow = this.btDevices[this.btIdx];
    this.btState = '连接中…';
    this.btResult = 'sppConnect → ' + dev.mac + ' UUID ' + SPP_UUID;
    const opts: socket.SppOptions = { uuid: SPP_UUID, secure: false, type: socket.SppType.SPP_RFCOMM };
    try {
      socket.sppConnect(dev.mac, opts, (err: BusinessError, id: number) => {
        if (err) {
          this.btState = '连接失败';
          this.btConnected = false;
          this.btSocketId = -1;
          this.btResult = 'SPP 连接失败: ' + err.code + ' ' + err.message;
          this.addHistory('bt-connect', 0, 'error', err.message);
          return;
        }
        this.btSocketId = id;
        this.btConnected = true;
        this.btState = '已连接 SPP #' + id.toString();
        this.btResult = 'SPP 已连接: ' + dev.name + ' (' + dev.mac + ')';
        this.addHistory('bt-connect', 0, 'ok', dev.name + ' ' + dev.mac);
        this.statusLine = '蓝牙 SPP 已连接 ' + dev.name;
        try {
          socket.on('sppRead', id, (data: ArrayBuffer) => {
            if (data.byteLength > 0) {
              sc.cutPushRx(data);
            }
          });
        } catch (e2) {
          this.btResult = 'sppRead 订阅失败: ' + JSON.stringify(e2);
        }
      });
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.btState = '连接异常';
      this.btResult = 'sppConnect exception: ' + e.code + ' ' + e.message;
    }
  }

  private stopBtTimer(): void {
    if (this.timerId >= 0) {
      clearInterval(this.timerId);
      this.timerId = -1;
    }
  }

  private btDisconnect(): void {
    this.stopBtTimer();
    this.btSending = false;
    if (this.btSocketId >= 0) {
      const id: number = this.btSocketId;
      try {
        socket.off('sppRead', id);
      } catch (err) {
        this.btResult = '';
      }
      try {
        socket.sppCloseClientSocket(id);
      } catch (err) {
        this.btResult = '';
      }
      this.addHistory('bt-disconnect', 0, 'ok', 'socket #' + id.toString());
      this.btSocketId = -1;
    }
    this.btConnected = false;
    this.btState = '未连接';
    this.btResult = 'SPP 已断开';
    this.statusLine = '蓝牙 SPP 已断开';
  }

  private btSend(): void {
    if (!this.btConnected || this.btSocketId < 0) {
      this.btResult = '请先连接 SPP';
      return;
    }
    this.stopBtTimer();
    try {
      const prep: CutSendResp = JSON.parse(sc.cutPrepareBt() as string) as CutSendResp;
      if (!prep.ok) {
        this.btResult = '队列准备失败: ' + prep.error;
        this.addHistory('bt-prepare', 0, 'error', prep.error);
        this.refreshProgress();
        return;
      }
      this.btSending = true;
      this.btSentChunks = 0;
      this.btTotalChunks = prep.chunks;
      this.btResult = '蓝牙 SPP 发送中: ' + prep.chunks.toString() + ' 包 / ' + prep.total_bytes.toString() + ' 字节' + (prep.stream_matches_plan ? ' · 与 dry-run 流一致' : ' · 与 dry-run 流不同');
      this.addHistory('bt-prepare', prep.total_bytes, 'ok', prep.machine + ' · ' + prep.chunks.toString() + ' 包');
      this.refreshProgress();
      this.timerId = setInterval(() => {
        this.btPump();
      }, 12);
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.btResult = 'bt prepare exception: ' + e.message;
    }
  }

  private finishBtSend(): void {
    this.stopBtTimer();
    this.btSending = false;
    this.refreshProgress();
    const p: CutProgress | null = this.lastProgress;
    const sent: number = p !== null ? p.sent_bytes : 0;
    this.btResult = '蓝牙 SPP 发送完成: ' + sent.toString() + ' 字节 / ' + this.btTotalChunks.toString() + ' 包';
    this.addHistory('bt-spp', sent, 'ok', 'SPP #' + this.btSocketId.toString() + ' · ' + this.qMachine + ' ' + this.qProtocol);
    this.statusLine = '蓝牙 SPP 发送完成 ' + sent.toString() + ' 字节';
  }

  private btPump(): void {
    if (!this.btConnected || !this.btSending || this.btSocketId < 0) {
      this.stopBtTimer();
      this.btSending = false;
      return;
    }
    try {
      for (let k = 0; k < 8; k++) {
        const len: number = sc.cutNextChunkLen() as number;
        if (len <= 0) {
          this.finishBtSend();
          return;
        }
        const chunk: ArrayBuffer | null = sc.cutNextChunk() as ArrayBuffer | null;
        if (chunk === null) {
          this.finishBtSend();
          return;
        }
        socket.sppWrite(this.btSocketId, chunk);
        const ack: CutProgress = JSON.parse(sc.cutAck(chunk.byteLength) as string) as CutProgress;
        this.applyProgress(ack);
        if (!ack.ok) {
          this.btSending = false;
          this.stopBtTimer();
          this.btResult = 'SPP 写入失败: ' + ack.error;
          this.addHistory('bt-spp', ack.sent_bytes, 'error', ack.error);
          return;
        }
        this.btSentChunks = ack.chunks_done;
        this.btTotalChunks = ack.chunks_total;
        if (ack.done) {
          this.finishBtSend();
          return;
        }
      }
    } catch (err) {
      const e: BusinessError = err as BusinessError;
      this.btSending = false;
      this.stopBtTimer();
      this.btResult = 'SPP 写入异常: ' + e.code + ' ' + e.message;
      this.appendUiLog('sppWrite error: ' + e.message);
      this.addHistory('bt-spp', 0, 'error', e.message);
    }
  }

  // ------------------------------------------------------------------ UI

  @Builder
  buildHeader() {
    Text('StencilCraft · USB OTG / 蓝牙切割')
      .fontSize(22).fontWeight(FontWeight.Bold).width('100%')
    Text('上游 StencilCraft v0.1.1 + craft-machine 切割协议 (GP-GL / HP-GL / DMPL / G-code)')
      .fontSize(11).fontColor('#475569').width('100%')
    Text(this.versionLine).fontSize(9).fontColor('#555555').width('100%')
    Text(this.statusLine).fontSize(11).fontColor('#0f766e').width('100%')
  }

  @Builder
  buildTabs() {
    Row({ space: 6 }) {
      Button('工作台').fontSize(12).height(32).layoutWeight(1)
        .backgroundColor(this.tab === 0 ? '#0f766e' : '#e2e8f0')
        .fontColor(this.tab === 0 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.tab = 0; })
      Button('USB OTG').fontSize(12).height(32).layoutWeight(1)
        .backgroundColor(this.tab === 1 ? '#0f766e' : '#e2e8f0')
        .fontColor(this.tab === 1 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.tab = 1; this.refreshUsb(); this.refreshProgress(); })
      Button('蓝牙 SPP').fontSize(12).height(32).layoutWeight(1)
        .backgroundColor(this.tab === 2 ? '#0f766e' : '#e2e8f0')
        .fontColor(this.tab === 2 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.tab = 2; this.refreshBt(); this.refreshProgress(); })
    }.width('100%')
  }

  @Builder
  buildWorkbench() {
    Text('机型与协议 (craft-machine machines.toml)').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    Select(this.machineOptions())
      .selected(this.machineIdx)
      .value(this.machineLabel())
      .font({ size: 12 })
      .width('100%')
      .onSelect((index: number, value: string) => { this.selectMachine(index); })
    Text(this.machineInfoLine()).fontSize(9).fontColor('#475569').width('100%')

    Text('图形来源 (stencilcraft-geom / stencilcraft-kerf)').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    Row({ space: 4 }) {
      Button('圆环').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.shapeKind === 'ring' ? '#2563eb' : '#cbd5e1')
        .fontColor(this.shapeKind === 'ring' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.shapeKind = 'ring'; })
      Button('星形').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.shapeKind === 'star' ? '#2563eb' : '#cbd5e1')
        .fontColor(this.shapeKind === 'star' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.shapeKind = 'star'; })
      Button('矩形').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.shapeKind === 'rect' ? '#2563eb' : '#cbd5e1')
        .fontColor(this.shapeKind === 'rect' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.shapeKind = 'rect'; })
      Button('六边形').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.shapeKind === 'polygon' ? '#2563eb' : '#cbd5e1')
        .fontColor(this.shapeKind === 'polygon' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.shapeKind = 'polygon'; this.shapeSides = 6; })
      Button('圆形').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.shapeKind === 'circle' ? '#2563eb' : '#cbd5e1')
        .fontColor(this.shapeKind === 'circle' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.shapeKind = 'circle'; })
    }.width('100%')

    Row({ space: 6 }) {
      Text('画板 W ' + this.boardW.toFixed(0)).fontSize(11).width(88)
      Slider({ value: this.boardW, min: 60, max: 400, step: 5 }).layoutWeight(1).onChange((v: number) => { this.boardW = v; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('画板 H ' + this.boardH.toFixed(0)).fontSize(11).width(88)
      Slider({ value: this.boardH, min: 60, max: 400, step: 5 }).layoutWeight(1).onChange((v: number) => { this.boardH = v; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('尺寸 ' + this.shapeSize.toFixed(0)).fontSize(11).width(88)
      Slider({ value: this.shapeSize, min: 20, max: 100, step: 1 }).layoutWeight(1).onChange((v: number) => { this.shapeSize = v; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('旋转 ' + this.shapeRot.toFixed(0) + '°').fontSize(11).width(88)
      Slider({ value: this.shapeRot, min: -180, max: 180, step: 5 }).layoutWeight(1).onChange((v: number) => { this.shapeRot = v; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('切缝补偿 ' + this.kerfMm.toFixed(2)).fontSize(11).width(96)
      Slider({ value: this.kerfMm, min: 0, max: 2, step: 0.05 }).layoutWeight(1).onChange((v: number) => { this.kerfMm = Math.round(v * 100) / 100; })
    }.width('100%')
    if (this.shapeKind === 'star' || this.shapeKind === 'polygon') {
      Row({ space: 6 }) {
        Text('边数 ' + Math.round(this.shapeSides).toString()).fontSize(11).width(96)
        Slider({ value: this.shapeSides, min: 3, max: 12, step: 1 }).layoutWeight(1).onChange((v: number) => { this.shapeSides = v; })
      }.width('100%')
    }
    if (this.shapeKind === 'star') {
      Row({ space: 6 }) {
        Text('内径比 ' + this.shapeInner.toFixed(2)).fontSize(11).width(96)
        Slider({ value: this.shapeInner, min: 0.15, max: 0.9, step: 0.05 }).layoutWeight(1).onChange((v: number) => { this.shapeInner = v; })
      }.width('100%')
    }
    if (this.shapeKind === 'ring') {
      Row({ space: 6 }) {
        Text('环宽 ' + this.shapeThick.toFixed(1)).fontSize(11).width(96)
        Slider({ value: this.shapeThick, min: 2, max: 24, step: 1 }).layoutWeight(1).onChange((v: number) => { this.shapeThick = v; })
      }.width('100%')
    }

    Text('切割参数 (craft-machine CutJob / Capabilities 校验)').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    Row({ space: 4 }) {
      Button('切割').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.opKind === 'cut' ? '#dc2626' : '#cbd5e1')
        .fontColor(this.opKind === 'cut' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.opKind = 'cut'; })
      Button('绘笔').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.opKind === 'draw' ? '#dc2626' : '#cbd5e1')
        .fontColor(this.opKind === 'draw' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.opKind = 'draw'; })
      Button('压痕').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.opKind === 'score' ? '#dc2626' : '#cbd5e1')
        .fontColor(this.opKind === 'score' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.opKind = 'score'; })
      Button('打孔').fontSize(11).height(28).layoutWeight(1)
        .backgroundColor(this.opKind === 'perforate' ? '#dc2626' : '#cbd5e1')
        .fontColor(this.opKind === 'perforate' ? '#ffffff' : '#0f172a')
        .onClick(() => { this.opKind = 'perforate'; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('force').fontSize(11).width(48)
      TextInput({ text: this.forceText, placeholder: '留空=面板值' }).height(30).fontSize(11).layoutWeight(1).onChange((v: string) => { this.forceText = v; })
      Text('speed').fontSize(11).width(48)
      TextInput({ text: this.speedText, placeholder: '留空=面板值' }).height(30).fontSize(11).layoutWeight(1).onChange((v: string) => { this.speedText = v; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('depth').fontSize(11).width(48)
      TextInput({ text: this.depthText, placeholder: 'AutoBlade 0-10，可留空' }).height(30).fontSize(11).layoutWeight(1).onChange((v: string) => { this.depthText = v; })
      Text('passes ' + Math.round(this.passes).toString()).fontSize(11).width(72)
      Slider({ value: this.passes, min: 1, max: 3, step: 1 }).width(110).onChange((v: number) => { this.passes = v; })
    }.width('100%')
    Row({ space: 4 }) {
      Button('走纸排序').fontSize(11).height(26).layoutWeight(1)
        .backgroundColor(this.orderIdx === 0 ? '#475569' : '#cbd5e1')
        .fontColor(this.orderIdx === 0 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.orderIdx = 0; })
      Button('速度排序').fontSize(11).height(26).layoutWeight(1)
        .backgroundColor(this.orderIdx === 1 ? '#475569' : '#cbd5e1')
        .fontColor(this.orderIdx === 1 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.orderIdx = 1; })
      Button('原始顺序').fontSize(11).height(26).layoutWeight(1)
        .backgroundColor(this.orderIdx === 2 ? '#475569' : '#cbd5e1')
        .fontColor(this.orderIdx === 2 ? '#ffffff' : '#0f172a')
        .onClick(() => { this.orderIdx = 2; })
    }.width('100%')
    Row({ space: 6 }) {
      Text('weld').fontSize(11).width(44)
      Toggle({ type: ToggleType.Switch, isOn: this.weld }).onChange((isOn: boolean) => { this.weld = isOn; })
      Text('mirror').fontSize(11).width(48)
      Toggle({ type: ToggleType.Switch, isOn: this.mirror }).onChange((isOn: boolean) => { this.mirror = isOn; })
      Text('interior').fontSize(11).width(56)
      Toggle({ type: ToggleType.Switch, isOn: this.interiorFirst }).onChange((isOn: boolean) => { this.interiorFirst = isOn; })
    }.width('100%')

    Row({ space: 6 }) {
      Button('生成切割指令 (Dry-run)').fontSize(13).height(38).layoutWeight(2).backgroundColor('#0f766e').onClick(() => { this.runDryRun(); })
      Button('清空队列').fontSize(11).height(38).layoutWeight(1).backgroundColor('#6b7280').onClick(() => { this.clearQueue(); })
    }.width('100%')
    Text(this.planStatus).fontSize(12).fontWeight(FontWeight.Medium).fontColor('#0f766e').width('100%')
    if (this.planError.length > 0) {
      Text('错误: ' + this.planError).fontSize(11).fontColor('#b91c1c').width('100%')
    }
    if (this.planInfo.length > 0) {
      Text(this.planInfo).fontSize(10).fontColor('#334155').width('100%')
    }
    if (this.preview.length > 0) {
      Text('指令预览 (前 48 条 / 3600 字符)').fontSize(10).fontColor('#64748b').width('100%')
      Text(this.preview).fontSize(9).fontFamily('monospace').fontColor('#0f172a').width('100%')
        .padding(6).backgroundColor('#f1f5f9').borderRadius(6)
    }
    if (this.qTotal > 0) {
      Progress({ value: this.qSent, total: Math.max(1, this.qTotal), type: ProgressType.Linear }).width('100%')
      Text('发送队列: ' + this.qSent.toString() + ' / ' + this.qTotal.toString() + ' 字节 · 包 ' + this.qChunksDone.toString() + ' / ' + this.qChunksTotal.toString() + ' · transport ' + this.qTransport + (this.qDone ? ' · done' : '')).fontSize(10).fontColor('#334155').width('100%')
    }
  }

  @Builder
  buildUsb() {
    Text('USB OTG — OpenHarmony USB Host + NDK USB DDK').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    Text('设备枚举: @ohos.usbManager.getDevices() / requestRight()；数据管道: libusb_ndk.z.so (OH_Usb_*)。')
      .fontSize(9).fontColor('#64748b').width('100%')
    Row({ space: 6 }) {
      Button('刷新 USB 设备').fontSize(11).height(32).layoutWeight(1).backgroundColor('#2563eb').onClick(() => { this.refreshUsb(); })
      Button('请求连接 / Claim Interface').fontSize(11).height(32).layoutWeight(1).backgroundColor('#0f766e').enabled(!this.usbBusy).onClick(() => { this.usbConnect(); })
      Button('释放接口').fontSize(11).height(32).layoutWeight(1).backgroundColor('#6b7280').enabled(this.usbOpen).onClick(() => { this.usbDisconnect(); })
    }.width('100%')
    Text('状态: ' + this.usbStatus + (this.usbOpen ? ' ✓' : ''))
      .fontSize(12).fontWeight(FontWeight.Medium).fontColor(this.usbOpen ? '#16a34a' : '#b45309').width('100%')
    if (this.usbDevices.length === 0) {
      Text('未发现 USB 设备。请确认已通过 OTG 转接器接入切割机，然后点击“刷新 USB 设备”。')
        .fontSize(10).fontColor('#64748b').width('100%')
    }
    ForEach(this.usbDevices, (d: UsbDevRow, idx: number) => {
      Row({ space: 6 }) {
        Text((idx === this.usbIdx ? '● ' : '○ ') + d.productName + ' / ' + d.name).fontSize(11).fontColor('#111827').layoutWeight(2)
        Text('VID:PID ' + this.hex4(d.vendorId) + ':' + this.hex4(d.productId) + ' · bus ' + d.busNum.toString() + ' addr ' + d.devAddress.toString()).fontSize(9).fontColor('#64748b').layoutWeight(2)
      }
      .width('100%').padding(6).borderRadius(4)
      .backgroundColor(idx === this.usbIdx ? '#dbeafe' : '#f1f5f9')
      .onClick(() => { this.usbIdx = idx; })
    }, (d: UsbDevRow) => d.name + ':' + d.busNum.toString() + ':' + d.devAddress.toString())
    if (this.usbEndpointInfo.length > 0) {
      Text('端点: ' + this.usbEndpointInfo).fontSize(10).fontColor('#0c4a6e').width('100%').padding(6).backgroundColor('#e0f2fe').borderRadius(6)
    }
    Button('通过 USB OTG 发送切割任务').fontSize(13).height(40).width('100%')
      .backgroundColor(this.usbOpen && !this.usbBusy ? '#0f766e' : '#94a3b8')
      .enabled(this.usbOpen && !this.usbBusy)
      .onClick(() => { this.usbSend(); })
    Text('发送使用 Rust OhosUsbTransport (craft-machine Transport) → C ABI 回调 → OH_Usb_SendPipeRequest 批量管道；Silhouette 机型执行完整固件查询/状态轮询/发送会话，G-code 机型逐行等待 ok 应答。')
      .fontSize(9).fontColor('#64748b').width('100%')
    if (this.usbResult.length > 0) {
      Text(this.usbResult).fontSize(10).fontColor('#0f172a').width('100%').padding(6).backgroundColor('#f1f5f9').borderRadius(6)
    }
    Text('设备回包 (RX): ' + (this.qRx.length > 0 ? this.qRx : '(无)')).fontSize(9).fontColor('#334155').width('100%')
    Button('刷新状态 / 回包').fontSize(11).height(30).width('100%').backgroundColor('#64748b').onClick(() => { this.refreshProgress(); })
  }

  @Builder
  buildBt() {
    Text('蓝牙 SPP — @ohos.bluetooth.socket (Classic RFCOMM)').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    Text('UUID ' + SPP_UUID + ' · 权限 ohos.permission.ACCESS_BLUETOOTH · 需先在系统蓝牙设置中配对切割机。')
      .fontSize(9).fontColor('#64748b').width('100%')
    Row({ space: 6 }) {
      Button('刷新已配对设备').fontSize(11).height(32).layoutWeight(1).backgroundColor('#2563eb').onClick(() => { this.refreshBt(); })
      Button('连接 SPP').fontSize(11).height(32).layoutWeight(1).backgroundColor('#0f766e').enabled(!this.btConnected).onClick(() => { this.btConnect(); })
      Button('断开').fontSize(11).height(32).layoutWeight(1).backgroundColor('#6b7280').enabled(this.btConnected).onClick(() => { this.btDisconnect(); })
    }.width('100%')
    Text('状态: ' + this.btState + ' · 系统蓝牙 ' + (this.btBluetoothOn ? '已开启' : '未开启/未知'))
      .fontSize(12).fontWeight(FontWeight.Medium).fontColor(this.btConnected ? '#16a34a' : '#b45309').width('100%')
    if (this.btDevices.length === 0) {
      Text('没有已配对的蓝牙设备。请在系统设置中与切割机配对后点击“刷新已配对设备”。')
        .fontSize(10).fontColor('#64748b').width('100%')
    }
    ForEach(this.btDevices, (d: BtDevRow, idx: number) => {
      Row({ space: 6 }) {
        Text((idx === this.btIdx ? '● ' : '○ ') + d.name).fontSize(11).fontColor('#111827').layoutWeight(1)
        Text(d.mac).fontSize(10).fontColor('#64748b')
      }
      .width('100%').padding(6).borderRadius(4)
      .backgroundColor(idx === this.btIdx ? '#dbeafe' : '#f1f5f9')
      .onClick(() => { this.btIdx = idx; })
    }, (d: BtDevRow) => d.mac)
    Button('通过蓝牙发送切割任务').fontSize(13).height(40).width('100%')
      .backgroundColor(this.btConnected && !this.btSending ? '#0f766e' : '#94a3b8')
      .enabled(this.btConnected && !this.btSending)
      .onClick(() => { this.btSend(); })
    if (this.btTotalChunks > 0) {
      Progress({ value: this.btSentChunks, total: Math.max(1, this.btTotalChunks), type: ProgressType.Linear }).width('100%')
      Text('蓝牙进度: 包 ' + this.btSentChunks.toString() + ' / ' + this.btTotalChunks.toString() + ' · 队列 ' + this.qSent.toString() + ' / ' + this.qTotal.toString() + ' 字节').fontSize(10).fontColor('#334155').width('100%')
    }
    if (this.btResult.length > 0) {
      Text(this.btResult).fontSize(10).fontColor('#0f172a').width('100%').padding(6).backgroundColor('#f1f5f9').borderRadius(6)
    }
    Text('设备回包 (sppRead → Rust rx 队列): ' + (this.qRx.length > 0 ? this.qRx : '(无)')).fontSize(9).fontColor('#334155').width('100%')
    Button('刷新状态 / 回包').fontSize(11).height(30).width('100%').backgroundColor('#64748b').onClick(() => { this.refreshProgress(); })
  }

  @Builder
  buildHistory() {
    Text('切割记录 / 日志').fontSize(13).fontWeight(FontWeight.Medium).width('100%')
    if (this.history.length === 0) {
      Text('暂无记录。干运行与传输操作会记录在这里。').fontSize(10).fontColor('#64748b').width('100%')
    }
    ForEach(this.history, (h: HistoryRow) => {
      Column({ space: 2 }) {
        Row({ space: 6 }) {
          Text(h.time).fontSize(10).fontColor('#64748b').width(56)
          Text(h.transport).fontSize(10).fontWeight(FontWeight.Medium).fontColor('#0f172a').width(88)
          Text(h.bytes.toString() + ' B').fontSize(10).fontColor('#334155').width(64)
          Text(h.status).fontSize(10).fontColor(h.status === 'ok' || h.status === 'queued' ? '#15803d' : '#b91c1c').layoutWeight(1)
        }.width('100%')
        if (h.note.length > 0) {
          Text(h.note).fontSize(9).fontColor('#475569').width('100%')
        }
      }
      .width('100%').padding(5).backgroundColor('#f8fafc').borderRadius(4)
    }, (h: HistoryRow) => h.id.toString())
    if (this.qError.length > 0) {
      Text('队列错误: ' + this.qError).fontSize(10).fontColor('#b91c1c').width('100%')
    }
    Text('Rust 桥接日志').fontSize(11).fontWeight(FontWeight.Medium).width('100%')
    Text(this.qLog.length > 0 ? this.qLog : '(空)').fontSize(8).fontFamily('monospace').fontColor('#0f172a').width('100%')
      .padding(6).backgroundColor('#f1f5f9').borderRadius(6)
  }

  build() {
    Scroll() {
      Column({ space: 8 }) {
        this.buildHeader()
        this.buildTabs()
        if (this.tab === 0) {
          this.buildWorkbench()
        }
        if (this.tab === 1) {
          this.buildUsb()
        }
        if (this.tab === 2) {
          this.buildBt()
        }
        this.buildHistory()
        Text('说明: 协议编码来自上游 craft-machine / craft-plotter / craft-gcode；dry-run 无需硬件即可查看指令与排队数据包。USB 与蓝牙发送路径已通过主机测试与编译验证，尚未在真机与真实切割机上实测。')
          .fontSize(9).fontColor('#64748b').width('100%')
      }
      .padding(12)
      .width('100%')
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#f8fafc')
  }
}
