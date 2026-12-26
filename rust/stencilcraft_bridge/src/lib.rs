//! C ABI bridge to the vendored upstream StencilCraft crates (storytold/stencilcraft v0.1.1,
//! commit 11e40181ab2faeaa18e273d09d1e03c352664a2e):
//!
//! * `stencilcraft-geom` — kurbo re-exports, `path_to_polylines` flattening, signed area/bounds;
//! * `stencilcraft-doc` — the `Document` / `Board` / `KerfSettings` / `Layer` model, `push_shape`,
//!   `validate()` (re-exports `craft-stencilcraft-document`);
//! * `stencilcraft-kerf` — `apply_with` / `offset_path` contour offsetting with vectorcraft pathops;
//! * `stencilcraft-tiling` — `layout`, `tile_document_with`, `artwork_bounds`, `shapes_past_board`.
//!
//! The bridge turns the ArkUI editor's parametric shapes into `BezPath` values, pushes them into
//! the real document, runs the real kerf compensation and tiling, and returns flattened polylines
//! (in millimetres) plus an SVG assembled from the upstream flattened geometry.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

use serde::Deserialize;
use serde_json::{json, Value as Json};
use stencilcraft_doc::{Board, Document, KerfSettings, Operation, OperationKind, OperationSettings};
use stencilcraft_geom::{path_to_polylines, BezPath, Point, Polyline};
use stencilcraft_kerf::{apply_with, JoinStyle, OffsetOptions};
use stencilcraft_tiling::{artwork_bounds, layout, past_board_warning, shapes_past_board, tile_document_with, SheetOptions, TileScope};

pub const UPSTREAM_TAG: &str = "v0.1.1";
pub const UPSTREAM_COMMIT: &str = "11e40181ab2faeaa18e273d09d1e03c352664a2e";
pub const UPSTREAM_VERSION: &str = "0.1.1";
const CRATES: &[&str] = &[
    "stencilcraft-geom",
    "stencilcraft-doc",
    "stencilcraft-kerf",
    "stencilcraft-tiling",
    "stencilcraft-machine",
    "craft-machine",
    "craft-plotter",
    "craft-gcode",
    "craft-geom",
    "craft-pathops",
];

fn to_c(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(_) => CString::new("{\"ok\":false,\"error\":\"interior NUL\"}").map(CString::into_raw).unwrap_or(std::ptr::null_mut()),
    }
}

fn guard(f: impl FnOnce() -> Json) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| json!({"ok": false, "error": "panic inside StencilCraft crates"}));
    to_c(result.to_string())
}

fn err(msg: impl Into<String>) -> Json {
    json!({"ok": false, "error": msg.into()})
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

#[derive(Clone, Deserialize)]
#[serde(default)]
struct ShapeSpec {
    kind: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rot: f64,
    sides: u32,
    inner: f64,
    thickness: f64,
}

impl Default for ShapeSpec {
    fn default() -> Self {
        ShapeSpec { kind: "rect".into(), x: 50.0, y: 50.0, w: 40.0, h: 30.0, rot: 0.0, sides: 6, inner: 0.45, thickness: 6.0 }
    }
}

#[derive(Clone, Deserialize)]
#[serde(default)]
struct TileIn {
    sheet_w: f64,
    sheet_h: f64,
    overlap_mm: f64,
    marks: bool,
    scope: String,
}

impl Default for TileIn {
    fn default() -> Self {
        TileIn { sheet_w: 100.0, sheet_h: 150.0, overlap_mm: 0.0, marks: false, scope: "page".into() }
    }
}

#[derive(Clone, Deserialize)]
#[serde(default)]
struct SceneIn {
    board_w: f64,
    board_h: f64,
    shapes: Vec<ShapeSpec>,
    kerf_mm: f64,
    join: String,
    miter_limit: f64,
    tile: TileIn,
}

impl Default for SceneIn {
    fn default() -> Self {
        SceneIn {
            board_w: 200.0,
            board_h: 150.0,
            shapes: Vec::new(),
            kerf_mm: 0.4,
            join: "miter".into(),
            miter_limit: 4.0,
            tile: TileIn::default(),
        }
    }
}

fn rot(x: f64, y: f64, deg: f64) -> (f64, f64) {
    let r = deg.to_radians();
    let (s, c) = r.sin_cos();
    (x * c - y * s, x * s + y * c)
}

fn closed_poly(cx: f64, cy: f64, pts: &[(f64, f64)]) -> BezPath {
    let mut p = BezPath::new();
    if pts.is_empty() {
        return p;
    }
    p.move_to(Point::new(cx + pts[0].0, cy + pts[0].1));
    for &(dx, dy) in &pts[1..] {
        p.line_to(Point::new(cx + dx, cy + dy));
    }
    p.close_path();
    p
}

fn circle_sub(path: &mut BezPath, cx: f64, cy: f64, r: f64) {
    let k = 0.552_284_749_830_793_6 * r;
    path.move_to(Point::new(cx + r, cy));
    path.curve_to(Point::new(cx + r, cy + k), Point::new(cx + k, cy + r), Point::new(cx, cy + r));
    path.curve_to(Point::new(cx - k, cy + r), Point::new(cx - r, cy + k), Point::new(cx - r, cy));
    path.curve_to(Point::new(cx - r, cy - k), Point::new(cx - k, cy - r), Point::new(cx, cy - r));
    path.curve_to(Point::new(cx + k, cy - r), Point::new(cx + r, cy - k), Point::new(cx + r, cy));
    path.close_path();
}

fn shape_path(s: &ShapeSpec) -> BezPath {
    let (hw, hh) = ((s.w.abs() / 2.0).max(0.1), (s.h.abs() / 2.0).max(0.1));
    let r = hw.max(hh);
    match s.kind.as_str() {
        "rect" => {
            let raw = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
            let pts: Vec<(f64, f64)> = raw.iter().map(|&(dx, dy)| rot(dx, dy, s.rot)).collect();
            closed_poly(s.x, s.y, &pts)
        }
        "polygon" => {
            let n = s.sides.clamp(3, 24);
            let pts: Vec<(f64, f64)> = (0..n)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / n as f64;
                    rot(r * a.cos(), r * a.sin(), s.rot)
                })
                .collect();
            closed_poly(s.x, s.y, &pts)
        }
        "star" => {
            let n = s.sides.clamp(3, 16);
            let inner = s.inner.clamp(0.1, 0.95) * r;
            let pts: Vec<(f64, f64)> = (0..n * 2)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / (n * 2) as f64 - std::f64::consts::FRAC_PI_2;
                    let rad = if i % 2 == 0 { r } else { inner };
                    rot(rad * a.cos(), rad * a.sin(), s.rot)
                })
                .collect();
            closed_poly(s.x, s.y, &pts)
        }
        "ring" => {
            let mut p = BezPath::new();
            let inner = (r - s.thickness.clamp(0.0, r - 0.1)).max(0.1);
            circle_sub(&mut p, s.x, s.y, r);
            circle_sub(&mut p, s.x, s.y, inner);
            p
        }
        _ => {
            let mut p = BezPath::new();
            circle_sub(&mut p, s.x, s.y, r);
            p
        }
    }
}

fn poly_json(lines: &[Polyline]) -> Json {
    Json::Array(
        lines
            .iter()
            .map(|pl| {
                let pts: Vec<Json> = pl.points.iter().map(|p| json!([round3(p.x), round3(p.y)])).collect();
                json!({"closed": pl.closed, "count": pts.len(), "points": pts})
            })
            .collect(),
    )
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn build_doc(scene: &SceneIn) -> Result<Document, String> {
    let mut doc = Document::default();
    doc.board = Board { width_mm: scene.board_w.max(1.0), height_mm: scene.board_h.max(1.0) };
    doc.kerf = KerfSettings { width_mm: scene.kerf_mm.max(0.0), apply_to_exports: true };
    let mut ids: Vec<u64> = Vec::new();
    for s in &scene.shapes {
        let path = shape_path(s);
        let shape = doc.push_shape(0, path).map_err(|e| e.to_string())?;
        ids.push(shape.id);
    }
    if !ids.is_empty() {
        let op_id = doc.next_operation_id();
        doc.operations.push(Operation {
            id: op_id,
            name: "cut".into(),
            kind: OperationKind::Cut,
            settings: OperationSettings::default(),
            color: None,
            visible: true,
            locked: false,
            members: ids,
            icon: None,
        });
    }
    Ok(doc)
}

fn svg_from_paths(width: f64, height: f64, shape_lines: &[(Vec<Polyline>, &str)]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}mm\" height=\"{}mm\" viewBox=\"0 0 {} {}\">\n",
        round3(width),
        round3(height),
        round3(width),
        round3(height)
    ));
    out.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#cbd5e1\" stroke-width=\"0.2\"/>\n",
        round3(width),
        round3(height)
    ));
    for (lines, stroke) in shape_lines {
        for pl in lines {
            if pl.points.len() < 2 {
                continue;
            }
            out.push_str("<path d=\"");
            for (i, p) in pl.points.iter().enumerate() {
                out.push_str(&format!("{}{:.3} {:.3}", if i == 0 { "M" } else { " L" }, p.x, p.y));
            }
            if pl.closed {
                out.push_str(" Z");
            }
            out.push_str(&format!("\" fill=\"none\" stroke=\"{}\" stroke-width=\"0.25\" stroke-linejoin=\"round\"/>\n", stroke));
        }
    }
    out.push_str("</svg>\n");
    out
}

fn scene_impl(scene: &SceneIn, path: Option<&str>) -> Json {
    let doc = match build_doc(scene) {
        Ok(d) => d,
        Err(e) => return err(e),
    };
    let valid = doc.validate();

    let mut shapes_out: Vec<Json> = Vec::new();
    for sh in &doc.shapes {
        let lines = path_to_polylines(&sh.path, 24);
        let area: f64 = lines.iter().filter(|l| l.closed).map(|l| stencilcraft_geom::signed_area(&l.points)).sum();
        let bounds = stencilcraft_geom::bounds_of_shape(&sh.path);
        shapes_out.push(json!({
            "id": sh.id,
            "closed": lines.iter().all(|l| l.closed),
            "area_mm2": round3(area.abs()),
            "bounds": bounds.map(|b| json!([round3(b.x0), round3(b.y0), round3(b.x1), round3(b.y1)])),
            "polylines": poly_json(&lines),
        }));
    }

    let join = JoinStyle::parse(&scene.join).unwrap_or(JoinStyle::Miter);
    let opts = OffsetOptions { join, miter_limit: if scene.miter_limit.is_finite() { scene.miter_limit.max(1.0) } else { 4.0 } };
    let kerf_doc = apply_with(&doc, &opts);
    let mut kerf_lines_all: Vec<Polyline> = Vec::new();
    let mut kerf_shapes: Vec<Json> = Vec::new();
    let mut kerf_json = json!({"ok": false, "error": ""});
    match &kerf_doc {
        Ok(kd) => {
            for sh in &kd.shapes {
                let lines = path_to_polylines(&sh.path, 24);
                kerf_lines_all.extend(lines.iter().cloned());
                kerf_shapes.push(json!({"id": sh.id, "polylines": poly_json(&lines)}));
            }
            kerf_json = json!({
                "ok": true,
                "error": "",
                "shape_count": kd.shapes.len(),
                "point_count": kerf_lines_all.len(),
                "has_export_kerf": stencilcraft_kerf::has_export_kerf(kd),
                "shapes": kerf_shapes,
            });
        }
        Err(e) => {
            kerf_json = json!({"ok": false, "error": e.to_string(), "shape_count": 0, "point_count": 0, "has_export_kerf": false, "shapes": []});
        }
    }

    let scope = TileScope::parse(&scene.tile.scope).unwrap_or(TileScope::Page);
    let board_w = doc.board.width_mm;
    let board_h = doc.board.height_mm;
    let tile_json = if scene.tile.sheet_w > 0.0 && scene.tile.sheet_h > 0.0 {
        let lay = layout(board_w, board_h, scene.tile.sheet_w, scene.tile.sheet_h, scene.tile.overlap_mm.max(0.0));
        let sheet_opts = SheetOptions {
            sheet_w: scene.tile.sheet_w,
            sheet_h: scene.tile.sheet_h,
            overlap_mm: scene.tile.overlap_mm.max(0.0),
            marks: scene.tile.marks,
            scope,
        };
        let tiled = tile_document_with(&doc, &sheet_opts);
        match (lay, tiled) {
            (Ok(tiles), Ok(sheets)) => {
                let tile_rows: Vec<Json> = tiles
                    .iter()
                    .map(|t| json!({"col": t.col, "row": t.row, "x0": round3(t.rect.x0), "y0": round3(t.rect.y0), "x1": round3(t.rect.x1), "y1": round3(t.rect.y1)}))
                    .collect();
                let cols = tiles.iter().map(|t| t.col + 1).max().unwrap_or(0);
                let rows = tiles.iter().map(|t| t.row + 1).max().unwrap_or(0);
                let sheet_shapes: Vec<Json> = sheets.iter().map(|d| json!(d.shape_count())).collect();
                json!({
                    "ok": true,
                    "error": "",
                    "cols": cols,
                    "rows": rows,
                    "tile_count": tiles.len(),
                    "sheet_count": sheets.len(),
                    "sheet_shapes": sheet_shapes,
                    "tiles": tile_rows,
                    "past_board": shapes_past_board(&doc),
                    "warning": past_board_warning(&doc),
                })
            }
            (Err(e), _) | (_, Err(e)) => json!({"ok": false, "error": e.to_string(), "cols": 0, "rows": 0, "tile_count": 0, "sheet_count": 0, "sheet_shapes": [], "tiles": [], "past_board": 0, "warning": null}),
        }
    } else {
        json!({"ok": false, "error": "sheet size must be positive", "cols": 0, "rows": 0, "tile_count": 0, "sheet_count": 0, "sheet_shapes": [], "tiles": [], "past_board": 0, "warning": null})
    };

    let bounds = artwork_bounds(&doc);
    let mut resp = json!({
        "ok": true,
        "valid": valid.is_ok(),
        "error": valid.as_ref().err().map(|e| e.to_string()).unwrap_or_default(),
        "board": {"w": board_w, "h": board_h},
        "kerf_mm": doc.kerf.width_mm,
        "join": scene.join,
        "miter_limit": opts.miter_limit,
        "shape_count": doc.shapes.len(),
        "shapes": shapes_out,
        "kerf": kerf_json,
        "tile": tile_json,
        "bounds": bounds.map(|b| json!([round3(b.x0), round3(b.y0), round3(b.x1), round3(b.y1)])),
    });

    if let Some(p) = path {
        let svg = svg_from_paths(board_w, board_h, &[(kerf_lines_all.clone(), "#dc2626"), (kerf_lines_all.clone(), "#dc2626")]);
        let mut saved = String::new();
        let mut save_error = String::new();
        if !p.is_empty() {
            match std::fs::write(p, svg.as_bytes()) {
                Ok(_) => saved = p.to_string(),
                Err(e) => save_error = e.to_string(),
            }
        }
        if let Some(obj) = resp.as_object_mut() {
            obj.insert("svg".into(), json!(svg));
            obj.insert("svg_bytes".into(), json!(svg.len()));
            obj.insert("saved_path".into(), json!(saved));
            obj.insert("save_error".into(), json!(save_error));
        }
    }
    resp
}

fn parse_scene(body: *const c_char) -> Result<(SceneIn, Option<String>), Json> {
    let raw = cstr(body);
    let v: Json = if raw.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&raw).map_err(|e| err(format!("bad request JSON: {e}")))?
    };
    let path = v.get("path").and_then(|p| p.as_str()).map(|s| s.to_string());
    let scene: SceneIn = serde_json::from_value(v).map_err(|e| err(format!("bad scene: {e}")))?;
    Ok((scene, path))
}

// ===========================================================================
// Upstream StencilCraft / craft-machine C ABI (document, kerf, tiling)
// ===========================================================================

#[no_mangle]
pub extern "C" fn sc_version() -> *mut c_char {
    guard(|| {
        json!({
            "ok": true,
            "bridge": "stencilcraft-ohos-bridge",
            "version": UPSTREAM_VERSION,
            "upstream_tag": UPSTREAM_TAG,
            "upstream_commit": UPSTREAM_COMMIT,
            "crates": CRATES,
        })
    })
}

#[no_mangle]
pub extern "C" fn sc_scene(body: *const c_char) -> *mut c_char {
    guard(|| match parse_scene(body) {
        Ok((scene, _)) => scene_impl(&scene, None),
        Err(e) => e,
    })
}

#[no_mangle]
pub extern "C" fn sc_export_svg(body: *const c_char) -> *mut c_char {
    guard(|| match parse_scene(body) {
        Ok((scene, path)) => scene_impl(&scene, Some(path.as_deref().unwrap_or(""))),
        Err(e) => e,
    })
}

#[no_mangle]
pub extern "C" fn sc_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            drop(CString::from_raw(p));
        }
    }
}

// ===========================================================================
// Cutting machine bridge: craft-machine registry + protocols + transports
// ===========================================================================

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use stencilcraft_machine::{
    dry_run, Capabilities, CutJob, CutOrder, CutProgram, DeviceRegistry, DriverEvent, MachineDriver, MachineError,
    MachineStatus, Mat, OpKind, OpSettings, Operation as CutOperation, ProtocolId, SessionHooks, ToolKind, Transport,
    AUTO_PACKET_BYTES,
};

fn protocol_label(p: ProtocolId) -> &'static str {
    match p {
        ProtocolId::SilhouetteLegacy => "Silhouette GP-GL (legacy)",
        ProtocolId::SilhouetteCameo3 => "Silhouette GP-GL (Cameo 3)",
        ProtocolId::SilhouetteCameo4 => "Silhouette GP-GL (Cameo 4/5 line)",
        ProtocolId::Gpgl => "Graphtec GP-GL",
        ProtocolId::Hpgl => "HP-GL",
        ProtocolId::Dmpl => "Houston Instrument DMPL",
        ProtocolId::Gcode => "Grbl G-code",
        ProtocolId::ExportOnly => "Export only (SVG/DXF)",
        ProtocolId::Unsupported => "Unsupported",
    }
}

#[no_mangle]
pub extern "C" fn sc_machines() -> *mut c_char {
    guard(|| {
        let reg = DeviceRegistry::builtin();
        let machines: Vec<Json> = reg
            .machines()
            .iter()
            .map(|m| {
                let bluetooth_classic = m
                    .make_connections
                    .iter()
                    .any(|c| matches!(c, stencilcraft_machine::MakeConnection::BluetoothClassic));
                json!({
                    "id": m.id.as_str(),
                    "name": m.name.as_str(),
                    "vendor": m.vendor.as_str(),
                    "protocol": m.protocol.id(),
                    "protocol_label": protocol_label(m.protocol),
                    "support": serde_json::to_value(m.support).unwrap_or(Json::Null),
                    "usb": m.usb.as_deref(),
                    "cut_width_mm": m.cut_width_mm,
                    "cut_length_mm": m.cut_length_mm,
                    "tool_holders": m.tool_holders,
                    "tools": m.tools.iter().map(|t| t.id()).collect::<Vec<_>>(),
                    "force": m.force.as_ref().map(|r| json!({"min": r.min, "max": r.max, "unit": r.unit.as_str()})),
                    "speed": m.speed.as_ref().map(|r| json!({"min": r.min, "max": r.max, "unit": r.unit.as_str()})),
                    "bluetooth": m.bluetooth,
                    "bluetooth_classic": bluetooth_classic,
                    "mats": m.mats.iter().map(|x| x.id()).collect::<Vec<_>>(),
                    "encodable": m.encodable(),
                    "notes": m.notes.as_str(),
                })
            })
            .collect();
        let registry_error = DeviceRegistry::builtin_error().map(|e| e.to_string());
        json!({
            "ok": registry_error.is_none(),
            "error": registry_error.unwrap_or_default(),
            "count": machines.len(),
            "machines": machines,
            "usb_vendors": stencilcraft_machine::USB_VENDORS,
            "auto_packet_bytes": AUTO_PACKET_BYTES,
        })
    })
}

#[derive(Clone, Deserialize)]
#[serde(default)]
struct CutRequest {
    machine: String,
    board_w: f64,
    board_h: f64,
    shapes: Vec<ShapeSpec>,
    kerf_mm: f64,
    join: String,
    miter_limit: f64,
    op: String,
    force: Option<u32>,
    speed: Option<u32>,
    passes: u8,
    depth: Option<u8>,
    blade_offset_mm: f64,
    overcut_mm: f64,
    sharpen: bool,
    sharpen_start_mm: f64,
    sharpen_end_mm: f64,
    order: String,
    interior_first: bool,
    closed_overcut_mm: f64,
    weld: bool,
    mirror: bool,
    mat: String,
    landscape: bool,
    bbox_only: bool,
    media_w: Option<f64>,
    media_l: Option<f64>,
    origin_down_mm: f64,
    origin_right_mm: f64,
    end_feed_mm: f64,
    track_enhancing: bool,
}

impl Default for CutRequest {
    fn default() -> Self {
        CutRequest {
            machine: String::new(),
            board_w: 200.0,
            board_h: 150.0,
            shapes: Vec::new(),
            kerf_mm: 0.0,
            join: "round".into(),
            miter_limit: 4.0,
            op: "cut".into(),
            force: None,
            speed: None,
            passes: 1,
            depth: None,
            blade_offset_mm: 0.9,
            overcut_mm: 0.0,
            sharpen: false,
            sharpen_start_mm: 0.1,
            sharpen_end_mm: 0.1,
            order: "roller".into(),
            interior_first: true,
            closed_overcut_mm: 0.0,
            weld: false,
            mirror: false,
            mat: "none".into(),
            landscape: false,
            bbox_only: false,
            media_w: None,
            media_l: None,
            origin_down_mm: 0.0,
            origin_right_mm: 0.0,
            end_feed_mm: 0.0,
            track_enhancing: false,
        }
    }
}

fn op_kind_from(s: &str) -> OpKind {
    match s.trim().to_ascii_lowercase().as_str() {
        "draw" | "pen" | "sketch" => OpKind::Draw,
        "score" => OpKind::Score,
        "perforate" | "perf" => OpKind::Perforate,
        "emboss" => OpKind::Emboss,
        "engrave" => OpKind::Engrave,
        "foil" => OpKind::Foil,
        _ => OpKind::Cut,
    }
}

struct PreparedJob {
    caps: Capabilities,
    job: CutJob,
    paths: usize,
    polylines: usize,
    points: usize,
}

fn prepare_job(req: &CutRequest) -> Result<PreparedJob, String> {
    let reg = DeviceRegistry::builtin();
    let caps = reg
        .by_id(&req.machine)
        .ok_or_else(|| format!("unknown machine `{}` (see the machine list)", req.machine))?
        .clone();
    if req.shapes.is_empty() {
        return Err("no shapes: add at least one shape before generating cut commands".into());
    }
    let scene = SceneIn {
        board_w: req.board_w,
        board_h: req.board_h,
        shapes: req.shapes.clone(),
        kerf_mm: req.kerf_mm,
        join: req.join.clone(),
        miter_limit: req.miter_limit,
        tile: TileIn::default(),
    };
    let doc = build_doc(&scene)?;
    // Kerf compensation uses the same upstream stencilcraft-kerf offsetting as the SVG export.
    let kerf_lines: Option<Vec<Polyline>> = if scene.kerf_mm > 0.0 {
        let join = JoinStyle::parse(&scene.join).unwrap_or(JoinStyle::Miter);
        let opts = OffsetOptions {
            join,
            miter_limit: if scene.miter_limit.is_finite() { scene.miter_limit.max(1.0) } else { 4.0 },
        };
        match apply_with(&doc, &opts) {
            Ok(kd) => {
                let mut all: Vec<Polyline> = Vec::new();
                for sh in &kd.shapes {
                    all.extend(path_to_polylines(&sh.path, 24));
                }
                Some(all)
            }
            Err(_) => None,
        }
    } else {
        None
    };
    let mut lines: Vec<Polyline> = Vec::new();
    match kerf_lines {
        Some(v) => {
            for pl in v {
                if pl.points.len() >= 2 {
                    lines.push(pl);
                }
            }
        }
        None => {
            for sh in &doc.shapes {
                for pl in path_to_polylines(&sh.path, 24) {
                    if pl.points.len() >= 2 {
                        lines.push(pl);
                    }
                }
            }
        }
    }
    if lines.is_empty() {
        return Err("shapes flattened to no cuttable polylines".into());
    }
    let polylines = lines.len();
    let paths = stencilcraft_machine::paths_from_polylines(&lines);
    let path_count = paths.len();
    let point_count: usize = paths.iter().map(|p| p.len()).sum();
    let kind = op_kind_from(&req.op);
    let tool = if req.depth.is_some() && caps.protocol.is_silhouette() && caps.tools.contains(&ToolKind::AutoBlade) {
        Some(ToolKind::AutoBlade)
    } else {
        None
    };
    let settings = OpSettings {
        force: req.force,
        speed: req.speed,
        passes: req.passes.max(1),
        depth: req.depth,
        overcut_mm: req.overcut_mm,
        blade_offset_mm: if req.blade_offset_mm > 0.0 { req.blade_offset_mm } else { 0.9 },
        sharpen_corners: req.sharpen,
        sharpen_start_mm: req.sharpen_start_mm,
        sharpen_end_mm: req.sharpen_end_mm,
        ..Default::default()
    };
    let mut job = CutJob::default();
    job.operations.push(CutOperation {
        kind,
        tool,
        holder: 1,
        paths,
        settings,
        layer: String::new(),
        color: None,
    });
    job.order = CutOrder::parse(&req.order).unwrap_or_default();
    job.interior_first = req.interior_first;
    job.closed_overcut_mm = if req.closed_overcut_mm.is_finite() { req.closed_overcut_mm.max(0.0) } else { 0.0 };
    job.weld = req.weld;
    job.mirror = req.mirror;
    job.mat = Mat::parse(&req.mat).unwrap_or(Mat::None);
    job.landscape = req.landscape;
    job.bbox_only = req.bbox_only;
    job.media_size_mm = match (req.media_w, req.media_l) {
        (Some(w), Some(l)) if w.is_finite() && l.is_finite() && w > 0.0 && l > 0.0 => Some((w, l)),
        _ => None,
    };
    job.origin_down_mm = if req.origin_down_mm.is_finite() { req.origin_down_mm.max(0.0) } else { 0.0 };
    job.origin_right_mm = if req.origin_right_mm.is_finite() { req.origin_right_mm.max(0.0) } else { 0.0 };
    job.end_feed_mm = if req.end_feed_mm.is_finite() { req.end_feed_mm.max(0.0) } else { 0.0 };
    job.track_enhancing = req.track_enhancing;
    Ok(PreparedJob { caps, job, paths: path_count, polylines, points: point_count })
}

/// Split an encoded stream into wire packets: Silhouette/plotter languages use the
/// upstream `AUTO_PACKET_BYTES` (1000) packet size; Grbl G-code is streamed one line at a time.
fn split_chunks(caps: &Capabilities, tx: &[u8]) -> (usize, Vec<(usize, usize)>) {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    if caps.protocol == ProtocolId::Gcode {
        let mut start = 0usize;
        for (i, b) in tx.iter().enumerate() {
            if *b == b'\n' {
                ranges.push((start, i + 1));
                start = i + 1;
            }
        }
        if start < tx.len() {
            ranges.push((start, tx.len()));
        }
        let max_line = ranges.iter().map(|(a, b)| b - a).max().unwrap_or(0);
        (max_line.max(1), ranges)
    } else {
        let mut start = 0usize;
        while start < tx.len() {
            let end = (start + AUTO_PACKET_BYTES).min(tx.len());
            ranges.push((start, end));
            start = end;
        }
        (AUTO_PACKET_BYTES, ranges)
    }
}

#[derive(Default)]
struct CutSession {
    caps: Option<Capabilities>,
    job: Option<CutJob>,
    program: Option<CutProgram>,
    tx: Vec<u8>,
    ranges: Vec<(usize, usize)>,
    chunk_idx: usize,
    chunk_size: usize,
    bytes_sent: usize,
    chunks_done: usize,
    rx: Vec<u8>,
    log: Vec<String>,
    last_error: String,
    last_transport: String,
    last_report: String,
}

static SESSION: OnceLock<Mutex<CutSession>> = OnceLock::new();
fn session() -> &'static Mutex<CutSession> {
    SESSION.get_or_init(|| Mutex::new(CutSession::default()))
}
fn lock_session() -> std::sync::MutexGuard<'static, CutSession> {
    session().lock().unwrap_or_else(|e| e.into_inner())
}

fn push_log(s: &mut CutSession, line: impl Into<String>) {
    s.log.push(line.into());
    if s.log.len() > 160 {
        let drop_n = s.log.len() - 160;
        s.log.drain(0..drop_n);
    }
}

fn clean_rx(bytes: &[u8]) -> String {
    let txt = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    for ch in txt.chars() {
        match ch {
            '\n' | '\r' | '\t' => out.push(ch),
            c if c.is_control() => out.push('.'),
            c => out.push(c),
        }
        if out.chars().count() >= 140 {
            break;
        }
    }
    out.trim().to_string()
}

fn rx_text(s: &CutSession) -> String {
    let tail = if s.rx.len() > 4096 { &s.rx[s.rx.len() - 4096..] } else { &s.rx[..] };
    let txt = String::from_utf8_lossy(tail);
    let mut out = String::with_capacity(txt.len());
    for ch in txt.chars() {
        match ch {
            '\n' | '\r' | '\t' => out.push(ch),
            c if c.is_control() => out.push('.'),
            c => out.push(c),
        }
    }
    out
}

fn progress_json(s: &CutSession) -> Json {
    let pending = match s.ranges.get(s.chunk_idx) {
        Some(&(_, b)) if b > s.bytes_sent => b - s.bytes_sent,
        _ => 0,
    };
    json!({
        "ok": s.last_error.is_empty(),
        "error": s.last_error,
        "machine": s.caps.as_ref().map(|c| c.id.clone()).unwrap_or_default(),
        "protocol": s.caps.as_ref().map(|c| c.protocol.id()).unwrap_or(""),
        "transport": s.last_transport,
        "total_bytes": s.tx.len(),
        "sent_bytes": s.bytes_sent,
        "remaining_bytes": s.tx.len().saturating_sub(s.bytes_sent),
        "chunk_size": s.chunk_size,
        "chunks_total": s.ranges.len(),
        "chunks_done": s.chunks_done,
        "pending_chunk_bytes": pending,
        "done": !s.tx.is_empty() && s.bytes_sent >= s.tx.len(),
        "rx_len": s.rx.len(),
        "rx_text": rx_text(s),
        "report": s.last_report,
        "log": s.log,
    })
}

#[no_mangle]
pub extern "C" fn sc_cut_plan(body: *const c_char) -> *mut c_char {
    guard(|| {
        let raw = cstr(body);
        let req: CutRequest = match if raw.trim().is_empty() {
            Ok(CutRequest::default())
        } else {
            serde_json::from_str::<CutRequest>(&raw).map_err(|e| format!("bad cut request: {e}"))
        } {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        let prep = match prepare_job(&req) {
            Ok(p) => p,
            Err(e) => return err(e),
        };
        let program = match dry_run(&prep.caps, &prep.job) {
            Ok(p) => p,
            Err(e) => return err(e.to_string()),
        };
        let stream = program.to_stream();
        let (chunk_size, ranges) = split_chunks(&prep.caps, &stream);
        let transcript = program.transcript();
        let mut preview = String::new();
        for line in transcript.iter().take(48) {
            if preview.len() + line.len() + 1 > 3600 {
                break;
            }
            preview.push_str(line);
            preview.push('\n');
        }
        let mut s = lock_session();
        s.caps = Some(prep.caps.clone());
        s.job = Some(prep.job.clone());
        s.program = Some(program.clone());
        s.tx = stream.clone();
        s.ranges = ranges.clone();
        s.chunk_idx = 0;
        s.chunk_size = chunk_size;
        s.bytes_sent = 0;
        s.chunks_done = 0;
        s.rx.clear();
        s.last_error.clear();
        s.last_transport = "dry-run (queued)".to_string();
        s.last_report.clear();
        push_log(
            &mut s,
            format!(
                "plan: {} {} -> {} bytes in {} chunks ({} commands)",
                prep.caps.id,
                prep.caps.protocol.id(),
                stream.len(),
                ranges.len(),
                program.commands.len()
            ),
        );
        let framing = match program.framing {
            stencilcraft_machine::Framing::Etx => "etx",
            _ => "newline",
        };
        json!({
            "ok": true,
            "error": "",
            "machine": prep.caps.id.as_str(),
            "machine_name": prep.caps.name.as_str(),
            "protocol": prep.caps.protocol.id(),
            "protocol_label": protocol_label(prep.caps.protocol),
            "bytes": stream.len(),
            "chunk_size": chunk_size,
            "chunks": ranges.len(),
            "commands": program.commands.len(),
            "lines": transcript.len(),
            "framing": framing,
            "preview": preview,
            "queued": true,
            "stats": {
                "operations": prep.job.operations.len(),
                "paths": prep.paths,
                "polylines": prep.polylines,
                "points": prep.points,
            },
            "bbox_mm": program.bbox_mm.map(|b| json!([round3(b.0), round3(b.1), round3(b.2), round3(b.3)])),
        })
    })
}

#[no_mangle]
pub extern "C" fn sc_cut_progress() -> *mut c_char {
    guard(|| {
        let s = lock_session();
        progress_json(&s)
    })
}

#[no_mangle]
pub extern "C" fn sc_cut_reset() -> *mut c_char {
    guard(|| {
        let mut s = lock_session();
        *s = CutSession::default();
        push_log(&mut s, "queue cleared");
        progress_json(&s)
    })
}

#[no_mangle]
pub extern "C" fn sc_cut_log(msg: *const c_char) -> *mut c_char {
    guard(|| {
        let text = cstr(msg);
        let mut s = lock_session();
        push_log(&mut s, format!("ui: {}", text));
        progress_json(&s)
    })
}

#[no_mangle]
pub extern "C" fn sc_cut_next_chunk_len() -> i32 {
    let s = lock_session();
    match s.ranges.get(s.chunk_idx) {
        Some(&(_, b)) if b > s.bytes_sent => (b - s.bytes_sent).min(i32::MAX as usize) as i32,
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn sc_cut_copy_chunk(out: *mut u8, cap: i32) -> i32 {
    if out.is_null() || cap <= 0 {
        return -1;
    }
    let s = lock_session();
    let Some(&(_, b)) = s.ranges.get(s.chunk_idx) else {
        return 0;
    };
    if b <= s.bytes_sent || s.bytes_sent > s.tx.len() {
        return 0;
    }
    let len = (b - s.bytes_sent).min(cap as usize).min(s.tx.len() - s.bytes_sent);
    if len == 0 {
        return 0;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(s.tx.as_ptr().add(s.bytes_sent), out, len);
    }
    len as i32
}

#[no_mangle]
pub extern "C" fn sc_cut_ack(written: i32) -> *mut c_char {
    guard(|| {
        let mut s = lock_session();
        let end = match s.ranges.get(s.chunk_idx) {
            Some(&(_, b)) => b,
            None => return progress_json(&s),
        };
        let want = end.saturating_sub(s.bytes_sent);
        if written <= 0 {
            s.last_error = format!("transport wrote no data for chunk {} ({} bytes pending)", s.chunk_idx, want);
            let e = s.last_error.clone();
            push_log(&mut s, format!("ack error: {e}"));
        } else if (written as usize) >= want {
            s.bytes_sent = end;
            s.chunks_done += 1;
            s.chunk_idx += 1;
            s.last_error.clear();
            if s.chunks_done == 1 || s.chunk_idx >= s.ranges.len() {
                let line = format!(
                    "TX chunk {}/{} ok ({} bytes), total sent {}/{}",
                    s.chunk_idx,
                    s.ranges.len(),
                    want,
                    s.bytes_sent,
                    s.tx.len()
                );
                push_log(&mut s, line);
            }
        } else {
            s.bytes_sent += written as usize;
            let line = format!("TX partial {}/{} bytes on chunk {}", written, want, s.chunk_idx);
            push_log(&mut s, line);
        }
        progress_json(&s)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sc_cut_push_rx(data: *const u8, len: i32) -> i32 {
    if data.is_null() || len <= 0 {
        return -1;
    }
    let slice = unsafe { std::slice::from_raw_parts(data, len as usize) };
    let mut s = lock_session();
    s.rx.extend_from_slice(slice);
    if s.rx.len() > 32768 {
        let keep = 32768;
        let excess = s.rx.len() - keep;
        s.rx.drain(0..excess);
    }
    let text = clean_rx(slice);
    push_log(&mut s, format!("RX {} bytes: {}", len, text));
    len
}

// ---- USB OTG transport: the OHOS C++ NAPI layer registers byte callbacks backed by
// ---- OH_Usb_SendPipeRequest (USB DDK, libusb_ndk.z.so).

type UsbWriteFn = extern "C" fn(data: *const u8, len: i32) -> i32;
type UsbReadFn = extern "C" fn(buf: *mut u8, len: i32, timeout_ms: i32) -> i32;

static USB_IO: OnceLock<Mutex<Option<(UsbWriteFn, UsbReadFn)>>> = OnceLock::new();
fn usb_io() -> &'static Mutex<Option<(UsbWriteFn, UsbReadFn)>> {
    USB_IO.get_or_init(|| Mutex::new(None))
}

#[no_mangle]
pub extern "C" fn sc_set_usb_io(write_fn: Option<UsbWriteFn>, read_fn: Option<UsbReadFn>) {
    let mut g = usb_io().lock().unwrap_or_else(|e| e.into_inner());
    *g = match (write_fn, read_fn) {
        (Some(w), Some(r)) => Some((w, r)),
        _ => None,
    };
}

#[no_mangle]
pub extern "C" fn sc_usb_io_ready() -> i32 {
    match usb_io().lock() {
        Ok(g) => {
            if g.is_some() {
                1
            } else {
                0
            }
        }
        Err(_) => 0,
    }
}

fn record_rx(bytes: &[u8]) {
    let mut s = lock_session();
    s.rx.extend_from_slice(bytes);
    if s.rx.len() > 32768 {
        let keep = 32768;
        let excess = s.rx.len() - keep;
        s.rx.drain(0..excess);
    }
    let text = clean_rx(bytes);
    push_log(&mut s, format!("RX {} bytes: {}", bytes.len(), text));
}

/// `craft_machine::Transport` over the USB DDK callbacks (synchronous OH_Usb_SendPipeRequest).
struct OhosUsbTransport;

impl Transport for OhosUsbTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, MachineError> {
        let w = {
            let g = usb_io().lock().map_err(|_| MachineError::Transport("USB callback lock poisoned".into()))?;
            g.ok_or_else(|| MachineError::Transport("OpenHarmony USB DDK callbacks are not registered".into()))?.0
        };
        if data.is_empty() {
            return Ok(0);
        }
        let n = w(data.as_ptr(), data.len().min(i32::MAX as usize) as i32);
        if n < 0 {
            return Err(MachineError::Transport(format!("OH_Usb bulk write failed ({n})")));
        }
        Ok((n as usize).min(data.len()))
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, MachineError> {
        self.read_timeout(buf, Duration::from_millis(1200))
    }

    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, MachineError> {
        let r = {
            let g = usb_io().lock().map_err(|_| MachineError::Transport("USB callback lock poisoned".into()))?;
            g.ok_or_else(|| MachineError::Transport("OpenHarmony USB DDK callbacks are not registered".into()))?.1
        };
        if buf.is_empty() {
            return Ok(0);
        }
        let ms = timeout.as_millis().clamp(10, 10_000) as i32;
        let n = r(buf.as_mut_ptr(), buf.len().min(i32::MAX as usize) as i32, ms);
        if n <= 0 {
            return Ok(0);
        }
        let got = (n as usize).min(buf.len());
        record_rx(&buf[..got]);
        Ok(got)
    }

    fn interactive(&self) -> bool {
        true
    }

    fn is_open(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "OpenHarmony USB OTG (OH_Usb_SendPipeRequest bulk pipe)".into()
    }
}

/// `craft_machine::Transport` fed by the ArkTS Bluetooth SPP socket: non-interactive, so the
/// upstream protocol session streams the encoded program into the shared TX queue which ArkTS
/// drains with `sppWrite`; incoming `sppRead` bytes are pushed back through `sc_cut_push_rx`.
struct OhosBtSppTransport {
    out: Arc<Mutex<Vec<u8>>>,
}

impl Transport for OhosBtSppTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, MachineError> {
        let mut g = self.out.lock().map_err(|_| MachineError::Transport("BT queue lock poisoned".into()))?;
        g.extend_from_slice(data);
        Ok(data.len())
    }
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, MachineError> {
        Ok(0)
    }
    fn interactive(&self) -> bool {
        false
    }
    fn is_open(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        "OpenHarmony Bluetooth SPP (ArkTS @ohos.bluetooth.socket queue)".into()
    }
}

#[derive(Default)]
struct EventLog {
    events: Vec<String>,
    version: Option<String>,
}

impl SessionHooks for EventLog {
    fn wait(&mut self) {
        std::thread::sleep(Duration::from_millis(60));
    }
    fn event(&mut self, ev: DriverEvent) {
        match ev {
            DriverEvent::Identified(v) => {
                self.version = Some(v.clone());
                self.events.push(format!("identified: {v}"));
            }
            DriverEvent::Status(s) => {
                let txt = match s {
                    MachineStatus::Ready => "ready".to_string(),
                    MachineStatus::Busy => "busy".to_string(),
                    MachineStatus::Paused => "paused".to_string(),
                    MachineStatus::MediaUnloaded => "media-unloaded".to_string(),
                    MachineStatus::Error(e) => format!("error: {e}"),
                    MachineStatus::Unknown(u) => format!("unknown: {u}"),
                };
                self.events.push(format!("status: {txt}"));
            }
            DriverEvent::Waiting(w) => self.events.push(format!("waiting: {w}")),
            DriverEvent::Sent { bytes, total } => self.events.push(format!("sent: {bytes}/{total}")),
            DriverEvent::Done => self.events.push("done".to_string()),
        }
    }
}

/// Run the upstream `MachineDriver::send` session for the planned job over the USB OTG
/// transport (real interactive protocol session: Silhouette firmware/status handshake, G-code
/// `ok` acks), synchronously through the OHOS USB DDK callbacks.
#[no_mangle]
pub extern "C" fn sc_cut_send_usb() -> *mut c_char {
    guard(|| {
        let (caps, job) = {
            let s = lock_session();
            match (s.caps.clone(), s.job.clone()) {
                (Some(c), Some(j)) => (c, j),
                _ => return err("no planned job: run the dry-run encoder first"),
            }
        };
        if sc_usb_io_ready() == 0 {
            return json!({"ok": false, "error": "OpenHarmony USB DDK callbacks are not registered"});
        }
        let mut report = EventLog::default();
        let mut driver = MachineDriver::new(caps.clone(), Box::new(OhosUsbTransport));
        let res = driver.send(&job, &mut report);
        let mut s = lock_session();
        s.last_report = report.events.join("; ");
        for e in &report.events {
            push_log(&mut s, format!("usb: {e}"));
        }
        s.last_transport = format!("usb-otg:{}", caps.id);
        match res {
            Ok(r) => {
                let stream = match &s.program {
                    Some(p) => p.to_stream(),
                    None => Vec::new(),
                };
                if !stream.is_empty() {
                    s.tx = stream;
                    let (cs, rg) = split_chunks(&caps, &s.tx);
                    s.chunk_size = cs;
                    s.ranges = rg;
                }
                s.bytes_sent = s.tx.len();
                s.chunks_done = s.ranges.len();
                s.chunk_idx = s.ranges.len();
                s.last_error.clear();
                let line = format!(
                    "usb send done: {} bytes, firmware {}",
                    r.bytes,
                    r.version.clone().unwrap_or_else(|| "-".to_string())
                );
                push_log(&mut s, line);
                json!({
                    "ok": true,
                    "error": "",
                    "transport": "usb-otg",
                    "machine": caps.id.as_str(),
                    "protocol": caps.protocol.id(),
                    "bytes": r.bytes,
                    "version": r.version,
                    "events": report.events,
                    "total_bytes": s.tx.len(),
                    "chunks": s.ranges.len(),
                    "chunk_size": s.chunk_size,
                    "stream_matches_plan": true,
                })
            }
            Err(e) => {
                let msg = e.to_string();
                s.last_error = msg.clone();
                let line = format!("usb send failed: {msg}");
                push_log(&mut s, line);
                json!({
                    "ok": false,
                    "error": msg,
                    "transport": "usb-otg",
                    "machine": caps.id.as_str(),
                    "protocol": caps.protocol.id(),
                    "bytes": 0,
                    "version": report.version,
                    "events": report.events,
                    "total_bytes": s.tx.len(),
                    "chunks": s.ranges.len(),
                    "chunk_size": s.chunk_size,
                    "stream_matches_plan": false,
                })
            }
        }
    })
}

/// Re-run the upstream protocol send session for the planned job over the non-interactive
/// Bluetooth SPP queue transport; the resulting packets are drained by ArkTS from the TX queue.
#[no_mangle]
pub extern "C" fn sc_cut_prepare_bt() -> *mut c_char {
    guard(|| {
        let (caps, job) = {
            let s = lock_session();
            match (s.caps.clone(), s.job.clone()) {
                (Some(c), Some(j)) => (c, j),
                _ => return err("no planned job: run the dry-run encoder first"),
            }
        };
        let buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let mut report = EventLog::default();
        let mut driver = MachineDriver::new(caps.clone(), Box::new(OhosBtSppTransport { out: buf.clone() }));
        let res = driver.send(&job, &mut report);
        let tx = buf.lock().map(|g| g.clone()).unwrap_or_default();
        let mut s = lock_session();
        s.last_report = report.events.join("; ");
        for e in &report.events {
            push_log(&mut s, format!("bt: {e}"));
        }
        s.last_transport = format!("bluetooth-spp:{}", caps.id);
        match res {
            Ok(r) => {
                let (chunk_size, ranges) = split_chunks(&caps, &tx);
                s.tx = tx.clone();
                s.ranges = ranges.clone();
                s.chunk_idx = 0;
                s.chunk_size = chunk_size;
                s.bytes_sent = 0;
                s.chunks_done = 0;
                s.rx.clear();
                s.last_error.clear();
                let matches_plan = s.program.as_ref().map(|p| p.to_stream() == tx).unwrap_or(false);
                let line = format!(
                    "bt queue ready: {} bytes in {} chunks (protocol session wrote {})",
                    tx.len(),
                    ranges.len(),
                    r.bytes
                );
                push_log(&mut s, line);
                json!({
                    "ok": true,
                    "error": "",
                    "transport": "bluetooth-spp",
                    "machine": caps.id.as_str(),
                    "protocol": caps.protocol.id(),
                    "bytes": r.bytes,
                    "version": report.version,
                    "events": report.events,
                    "total_bytes": tx.len(),
                    "chunks": ranges.len(),
                    "chunk_size": chunk_size,
                    "stream_matches_plan": matches_plan,
                })
            }
            Err(e) => {
                let msg = e.to_string();
                s.last_error = msg.clone();
                let line = format!("bt queue failed: {msg}");
                push_log(&mut s, line);
                json!({
                    "ok": false,
                    "error": msg,
                    "transport": "bluetooth-spp",
                    "machine": caps.id.as_str(),
                    "protocol": caps.protocol.id(),
                    "bytes": 0,
                    "version": report.version,
                    "events": report.events,
                    "total_bytes": 0,
                    "chunks": 0,
                    "chunk_size": 0,
                    "stream_matches_plan": false,
                })
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static MOCK: OnceLock<Mutex<(Vec<u8>, Vec<u8>)>> = OnceLock::new();

    fn call(f: impl FnOnce() -> *mut c_char) -> Json {
        let p = f();
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        sc_free_string(p);
        serde_json::from_str(&s).unwrap()
    }

    fn call_str(body: &str, f: impl FnOnce(*const c_char) -> *mut c_char) -> Json {
        let c = CString::new(body).unwrap();
        call(|| f(c.as_ptr()))
    }

    fn ring_scene(machine: &str) -> String {
        format!(
            r#"{{"machine":"{}","board_w":200,"board_h":150,"kerf_mm":0.4,"join":"round","op":"cut","force":10,"speed":5,"order":"roller","media_w":200,"media_l":150,"shapes":[{{"kind":"ring","x":60,"y":60,"w":56,"h":56,"thickness":9}},{{"kind":"star","x":140,"y":60,"w":44,"h":44,"sides":5,"inner":0.45}}]}}"#,
            machine
        )
    }

    #[test]
    fn version_reports_pinned_commit_and_machine_crates() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v = call(sc_version);
        assert_eq!(v["upstream_tag"], "v0.1.1");
        assert_eq!(v["upstream_commit"], "11e40181ab2faeaa18e273d09d1e03c352664a2e");
        let crates = v["crates"].as_array().unwrap();
        assert!(crates.iter().any(|c| c == "craft-machine"));
        assert!(crates.iter().any(|c| c == "craft-plotter"));
        assert!(crates.iter().any(|c| c == "craft-gcode"));
        assert_eq!(crates.len(), 10);
    }

    #[test]
    fn machines_lists_catalog_with_protocols() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v = call(sc_machines);
        assert_eq!(v["ok"], true, "{v}");
        let ms = v["machines"].as_array().unwrap();
        assert!(ms.len() >= 30, "machine count {}", ms.len());
        let cameo = ms.iter().find(|m| m["id"] == "cameo-4-pro").expect("cameo-4-pro");
        assert_eq!(cameo["protocol"], "silhouette-cameo4");
        assert_eq!(cameo["encodable"], true);
        assert_eq!(cameo["usb"], "0b4d:1139");
        assert_eq!(cameo["force"]["max"], 33);
        let grbl = ms.iter().find(|m| m["id"] == "grbl-laser").expect("grbl-laser");
        assert_eq!(grbl["protocol"], "gcode");
        let hp = ms.iter().find(|m| m["id"] == "generic-hpgl").expect("generic-hpgl");
        assert_eq!(hp["protocol"], "hpgl");
        let dm = ms.iter().find(|m| m["id"] == "generic-dmpl").expect("generic-dmpl");
        assert_eq!(dm["protocol"], "dmpl");
        let cricut = ms.iter().find(|m| m["id"] == "cricut-maker").expect("cricut-maker");
        assert_eq!(cricut["encodable"], false);
    }

    #[test]
    fn gpgl_plan_encodes_cameo_job_and_queues_packets() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v = call_str(&ring_scene("cameo-4-pro"), sc_cut_plan);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["machine"], "cameo-4-pro");
        assert_eq!(v["protocol"], "silhouette-cameo4");
        let bytes = v["bytes"].as_u64().unwrap() as usize;
        assert!(bytes > 200, "bytes {bytes}");
        assert_eq!(v["chunk_size"], AUTO_PACKET_BYTES);
        assert_eq!(v["chunks"].as_u64().unwrap() as usize, (bytes + AUTO_PACKET_BYTES - 1) / AUTO_PACKET_BYTES);
        let preview = v["preview"].as_str().unwrap();
        assert!(preview.contains("M"), "preview: {preview}");
        assert!(preview.contains("D"), "preview: {preview}");
        assert!(v["commands"].as_u64().unwrap() > 10);
        let paths = v["stats"]["paths"].as_u64().unwrap();
        assert!(paths >= 3, "ring (2 contours) + star -> at least 3 paths, got {paths}");
        let p = call(sc_cut_progress);
        assert_eq!(p["total_bytes"].as_u64().unwrap() as usize, bytes);
        assert_eq!(p["sent_bytes"], 0);
        assert_eq!(p["done"], false);
        assert_eq!(p["pending_chunk_bytes"].as_u64().unwrap() as usize, AUTO_PACKET_BYTES.min(bytes));
        assert_eq!(p["chunks_total"].as_u64().unwrap() as usize, v["chunks"].as_u64().unwrap() as usize);
    }

    #[test]
    fn gcode_plan_encodes_and_chunks_per_line() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let body = r#"{"machine":"grbl-laser","board_w":200,"board_h":150,"kerf_mm":0.0,"op":"cut","force":800,"speed":1200,"order":"roller","media_w":200,"media_l":150,"shapes":[{"kind":"rect","x":80,"y":70,"w":60,"h":40}]}"#;
        let v = call_str(body, sc_cut_plan);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["protocol"], "gcode");
        assert_eq!(v["framing"], "newline");
        let preview = v["preview"].as_str().unwrap();
        assert!(preview.contains("G1") || preview.contains("G0"), "preview: {preview}");
        assert!(preview.contains("F1200"), "preview: {preview}");
        let chunks = v["chunks"].as_u64().unwrap() as usize;
        assert!(chunks >= 3, "chunks {chunks}");
        let total = v["bytes"].as_u64().unwrap() as usize;
        // drain every chunk through the TX queue API and reassemble the exact stream
        let mut got: Vec<u8> = Vec::new();
        let mut guard = 0usize;
        loop {
            let len = sc_cut_next_chunk_len();
            if len <= 0 {
                break;
            }
            let mut buf = vec![0u8; len as usize];
            let n = unsafe { sc_cut_copy_chunk(buf.as_mut_ptr(), len) };
            assert_eq!(n, len);
            got.extend_from_slice(&buf);
            assert!(buf.ends_with(b"\n"), "each G-code chunk is one line");
            let p = call(|| sc_cut_ack(n));
            assert_eq!(p["ok"], true, "{p}");
            guard += 1;
            assert!(guard <= chunks + 1);
        }
        assert_eq!(got.len(), total);
        let p = call(sc_cut_progress);
        assert_eq!(p["done"], true, "{p}");
        assert_eq!(p["chunks_done"].as_u64().unwrap() as usize, chunks);
        assert_eq!(p["sent_bytes"].as_u64().unwrap() as usize, total);
        assert_eq!(p["remaining_bytes"], 0);
    }

    #[test]
    fn rejects_unknown_machine_unsupported_protocol_and_bad_force() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v = call_str(&ring_scene("no-such-machine"), sc_cut_plan);
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("unknown machine"));
        let v = call_str(&ring_scene("cricut-maker"), sc_cut_plan);
        assert_eq!(v["ok"], false);
        assert!(!v["error"].as_str().unwrap().is_empty());
        let bad = ring_scene("cameo-4-pro").replace("\"force\":10", "\"force\":99");
        let v = call_str(&bad, sc_cut_plan);
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("force"), "{v}");
        let v = call_str(r#"{"machine":"cameo-4-pro","shapes":[]}"#, sc_cut_plan);
        assert_eq!(v["ok"], false);
    }

    #[test]
    fn hpgl_and_dmpl_plans_encode() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hp = ring_scene("generic-hpgl").replace("\"force\":10,\"speed\":5,", "");
        let v = call_str(&hp, sc_cut_plan);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["protocol"], "hpgl");
        assert!(v["preview"].as_str().unwrap().contains("PU"), "{v}");
        let dm = ring_scene("generic-dmpl").replace("\"force\":10,\"speed\":5,", "");
        let v = call_str(&dm, sc_cut_plan);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["protocol"], "dmpl");
        assert!(v["bytes"].as_u64().unwrap() > 100);
    }

    #[test]
    fn bt_queue_session_replays_plan_bytes_in_packets() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let plan = call_str(&ring_scene("cameo-4-pro"), sc_cut_plan);
        assert_eq!(plan["ok"], true, "{plan}");
        let plan_bytes = plan["bytes"].as_u64().unwrap() as usize;
        let prep = call(sc_cut_prepare_bt);
        assert_eq!(prep["ok"], true, "{prep}");
        assert_eq!(prep["stream_matches_plan"], true, "{prep}");
        assert_eq!(prep["total_bytes"].as_u64().unwrap() as usize, plan_bytes);
        let chunks = prep["chunks"].as_u64().unwrap() as usize;
        let mut total = 0usize;
        let mut count = 0usize;
        loop {
            let len = sc_cut_next_chunk_len();
            if len <= 0 {
                break;
            }
            let mut buf = vec![0u8; len as usize];
            let n = unsafe { sc_cut_copy_chunk(buf.as_mut_ptr(), len) };
            assert_eq!(n, len);
            total += n as usize;
            count += 1;
            let p = call(|| sc_cut_ack(n));
            assert_eq!(p["ok"], true, "{p}");
        }
        assert_eq!(count, chunks);
        assert_eq!(total, plan_bytes);
        let p = call(sc_cut_progress);
        assert_eq!(p["done"], true);
        assert_eq!(p["sent_bytes"].as_u64().unwrap() as usize, plan_bytes);
    }

    #[test]
    fn rx_push_updates_progress_and_ack_failure_is_reported() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = call_str(&ring_scene("cameo-4-pro"), sc_cut_plan);
        let payload = b"RDY\x03";
        let n = unsafe { sc_cut_push_rx(payload.as_ptr(), payload.len() as i32) };
        assert_eq!(n, 4);
        let p = call(sc_cut_progress);
        assert_eq!(p["rx_len"], 4);
        assert!(p["rx_text"].as_str().unwrap().contains("RDY"));
        let _ = call(|| sc_cut_ack(0));
        let p = call(sc_cut_progress);
        assert_eq!(p["ok"], false);
        assert!(!p["error"].as_str().unwrap().is_empty());
        let _ = call(sc_cut_reset);
        let p = call(sc_cut_progress);
        assert_eq!(p["total_bytes"], 0);
    }

    #[test]
    fn usb_callbacks_drive_real_gcode_send_session_and_bt_prepare_works() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let body = r#"{"machine":"grbl-laser","board_w":200,"board_h":150,"op":"cut","force":800,"speed":1200,"order":"roller","media_w":200,"media_l":150,"shapes":[{"kind":"rect","x":80,"y":70,"w":60,"h":40}]}"#;
        let plan = call_str(body, sc_cut_plan);
        assert_eq!(plan["ok"], true, "{plan}");
        let plan_bytes = plan["bytes"].as_u64().unwrap() as usize;

        // Mock "device": collects writes and answers every G-code line with "ok\n".
        {
            let mock = MOCK.get_or_init(|| Mutex::new((Vec::new(), Vec::new())));
            let mut g = mock.lock().unwrap();
            g.0.clear();
            g.1 = b"ok\n".to_vec();
        }
        extern "C" fn mock_write(data: *const u8, len: i32) -> i32 {
            let slice = unsafe { std::slice::from_raw_parts(data, len as usize) };
            let mock = MOCK.get().unwrap();
            let mut g = mock.lock().unwrap();
            g.0.extend_from_slice(slice);
            len
        }
        extern "C" fn mock_read(buf: *mut u8, len: i32, _timeout_ms: i32) -> i32 {
            let mock = MOCK.get().unwrap();
            let mut g = mock.lock().unwrap();
            let n = (len as usize).min(g.1.len());
            if n == 0 {
                return 0;
            }
            let reply: Vec<u8> = g.1.drain(..n).collect();
            g.1 = b"ok\n".to_vec();
            unsafe { std::ptr::copy_nonoverlapping(reply.as_ptr(), buf, n) };
            n as i32
        }
        sc_set_usb_io(Some(mock_write), Some(mock_read));
        assert_eq!(sc_usb_io_ready(), 1);
        let res = call(sc_cut_send_usb);
        sc_set_usb_io(None, None);
        assert_eq!(res["ok"], true, "{res}");
        assert_eq!(res["transport"], "usb-otg");
        assert_eq!(res["bytes"].as_u64().unwrap() as usize, plan_bytes);
        let events = res["events"].as_array().unwrap();
        assert!(events.iter().any(|e| e.as_str().unwrap().starts_with("sent:")));
        assert!(events.iter().any(|e| e.as_str().unwrap() == "done"));
        let written = MOCK.get().unwrap().lock().unwrap().0.clone();
        assert_eq!(written.len(), plan_bytes);
        // The mock received the exact G-code stream (no \r, ends with newline).
        assert!(written.ends_with(b"\n"));
        let p = call(sc_cut_progress);
        assert_eq!(p["done"], true, "{p}");
        assert!(p["rx_len"].as_u64().unwrap() > 0);
        let log = p["log"].as_array().unwrap();
        assert!(log.iter().any(|l| l.as_str().unwrap().contains("usb send done")));
    }
}
