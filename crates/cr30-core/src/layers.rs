//! Per-layer toolpath generation: walls, gap fill, skins, infill, ironing.

use crate::belt::BeltTransform;
use crate::geom::{self, dist, EdgeGrid, Point, Shapes};
use crate::infill;
use crate::paths::{clip_above, merge_straight, order_nearest, ExtrusionPath, LayerPaths, Role, MIN_NOZZLE_Y};
use crate::settings::{InfillPattern, ProcessSettings, SeamMode, Settings, SupportStyle, WallOrder};
use crate::slice::LayerSlice;
use crate::support::SupportLayer;
use crate::walls;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// One object on the plate, sliced on the shared layer plan.
pub struct ObjectLayers {
    /// Effective settings (process profile + the object's overrides).
    pub s: Settings,
    pub slices: Vec<LayerSlice>,
    /// Painted "seam here" / "no seam" regions per layer (empty if unpainted).
    pub seam_enforce: Vec<Shapes>,
    pub seam_block: Vec<Shapes>,
    /// Lightning infill lines per layer (empty unless the pattern is Lightning).
    pub lightning: Vec<Vec<Vec<Point>>>,
}

impl ObjectLayers {
    pub fn new(s: Settings, slices: Vec<LayerSlice>) -> Self {
        ObjectLayers { s, slices, seam_enforce: Vec::new(), seam_block: Vec::new(), lightning: Vec::new() }
    }
}

pub struct LayerCtx<'a> {
    /// Plate-wide settings (supports, speeds).
    pub s: &'a Settings,
    pub t: BeltTransform,
    pub objects: &'a [ObjectLayers],
    pub supports: &'a [SupportLayer],
    /// Seam target X (to the right of every part) for aligned seams.
    pub seam_x: f64,
    /// Brim lines on the belt, per layer (may be empty).
    pub brims: &'a [Vec<ExtrusionPath>],
}

/// Regions shared by all islands of one object in a layer.
pub(crate) struct LayerRegions {
    /// Area that needs no solid skin (covered above, below and along the gantry).
    pub(crate) cover: Shapes,
    /// Exposed top-type surfaces (get top speed / ironing).
    top_exposed: Shapes,
    /// Previous layer shifted along the layer normal (what this layer rests on).
    prev: Shapes,
    prev_grid: Option<EdgeGrid>,
}

fn intersect_range(slices: &[LayerSlice], range: std::ops::Range<i64>) -> Shapes {
    let mut acc: Option<Shapes> = None;
    for j in range {
        if j < 0 || j as usize >= slices.len() {
            return Vec::new();
        }
        let s = &slices[j as usize].shapes;
        acc = Some(match acc {
            None => s.clone(),
            Some(a) => geom::intersection(&a, s),
        });
        if acc.as_ref().map_or(false, |a| a.is_empty()) {
            return Vec::new();
        }
    }
    acc.unwrap_or_default()
}

pub(crate) fn layer_regions(s: &Settings, t: &BeltTransform, slices: &[LayerSlice], i: usize) -> LayerRegions {
    let p = &s.process;
    let h = p.layer_height;
    let shapes = &slices[i].shapes;
    let ii = i as i64;
    let above = intersect_range(slices, ii + 1..ii + 1 + p.top_layers as i64);
    let below = intersect_range(slices, ii - p.bottom_layers as i64..ii);
    // World top / bottom surfaces show up as boundaries along the gantry (Y)
    // inside each layer. A point is covered if there is material d above and
    // below it along Y.
    let d_top = p.top_layers as f64 * h / t.sin;
    let d_bot = (p.bottom_layers as f64 * h).max(p.belt_floor_thickness) / t.sin;
    let up = geom::translate(shapes, 0.0, -d_top);
    let down = geom::translate(shapes, 0.0, d_bot);
    let mut cover = geom::intersection(&above, &below);
    cover = geom::intersection(&cover, &up);
    cover = geom::intersection(&cover, &down);

    let next = if i + 1 < slices.len() { slices[i + 1].shapes.clone() } else { Vec::new() };
    let mut top_exposed = geom::difference(shapes, &next);
    let world_top = geom::difference(shapes, &geom::translate(shapes, 0.0, -p.line_width * 2.0));
    top_exposed = geom::union(&top_exposed, &world_top);

    let (prev, prev_grid) = if i > 0 && !slices[i - 1].shapes.is_empty() {
        let dz = slices[i].z - slices[i - 1].z;
        let prev = geom::translate(&slices[i - 1].shapes, 0.0, t.normal_shift_dz(dz));
        let grid = EdgeGrid::new(&geom::offset(&prev, p.outer_wall_width * 0.15), 2.0);
        (prev, Some(grid))
    } else {
        (Vec::new(), None)
    };
    LayerRegions { cover, top_exposed, prev, prev_grid }
}

struct Island {
    walls: Vec<Vec<ExtrusionPath>>, // by wall index (0 = outer)
    /// Variable-width thin walls (printed with the outer wall).
    thin: Vec<ExtrusionPath>,
    gaps: Vec<ExtrusionPath>,
    fills: Vec<ExtrusionPath>,
    centre: Point,
    wall_order: WallOrder,
    seam: SeamMode,
    /// Index into the layer's seam paint grids.
    obj: usize,
}

/// Painted seam regions of one object in one layer.
struct SeamPaint {
    enforce: Option<EdgeGrid>,
    block: Option<EdgeGrid>,
}

pub fn build_layer(ctx: &LayerCtx, i: usize) -> LayerPaths {
    let s = ctx.s;
    let p = &s.process;
    let first = ctx.objects.first().and_then(|o| o.slices.get(i));
    let (z, height, step) = first.map(|l| (l.z, l.height, l.step)).unwrap_or((0.0, p.layer_height, 0.0));
    let mut out = LayerPaths { index: i, z, height, step, paths: Vec::new() };

    // Brim first (on the belt, ahead of everything), then supports: they
    // hold up what we print next.
    if let Some(b) = ctx.brims.get(i) {
        out.paths.extend(b.iter().cloned());
    }
    if let Some(sup) = ctx.supports.get(i) {
        out.paths.extend(support_paths(s, &ctx.t, sup, i, z));
    }

    let mut islands: Vec<Island> = Vec::new();
    let mut seam_paint: Vec<SeamPaint> = Vec::new();
    for (oi, obj) in ctx.objects.iter().enumerate() {
        let reach = obj.s.process.wall_count.max(1) as f64 * obj.s.process.line_width + obj.s.process.line_width;
        let grid = |v: &Vec<Shapes>, grow: f64| {
            v.get(i).filter(|r| !r.is_empty()).map(|r| EdgeGrid::new(&geom::offset(r, grow), 2.0))
        };
        // Inner loops look for their seam near the painted surface too.
        seam_paint.push(SeamPaint { enforce: grid(&obj.seam_enforce, reach), block: grid(&obj.seam_block, reach * 0.5) });
        let Some(sl) = obj.slices.get(i) else { continue };
        if sl.shapes.is_empty() {
            continue;
        }
        let regions = layer_regions(&obj.s, &ctx.t, &obj.slices, i);
        let flow = obj.s.material.flow_ratio / s.material.flow_ratio.max(1e-6);
        for shape in &sl.shapes {
            let mut isl = build_island(obj, &ctx.t, i, &regions, vec![shape.clone()]);
            isl.obj = oi;
            if (flow - 1.0).abs() > 1e-9 {
                for p in isl.walls.iter_mut().flatten().chain(&mut isl.thin).chain(&mut isl.gaps).chain(&mut isl.fills) {
                    p.flow *= flow;
                }
            }
            islands.push(isl);
        }
    }

    // Order islands nearest-neighbour, then emit walls/gaps/fills per island.
    let mut pos = out.paths.last().map(|p| p.last()).unwrap_or([0.0, 0.0]);
    while !islands.is_empty() {
        let k = (0..islands.len())
            .min_by(|&a, &b| {
                dist(pos, islands[a].centre).partial_cmp(&dist(pos, islands[b].centre)).unwrap()
            })
            .unwrap();
        let isl = islands.swap_remove(k);
        let n = isl.walls.len();
        let order: Vec<usize> = match isl.wall_order {
            WallOrder::InnerOuter => (0..n).rev().collect(),
            WallOrder::OuterInner => (0..n).collect(),
            WallOrder::InnerOuterInner => {
                if n >= 3 {
                    let mut v: Vec<usize> = (2..n).rev().collect();
                    v.push(0);
                    v.push(1);
                    v
                } else {
                    (0..n).rev().collect()
                }
            }
        };
        let mut walls = isl.walls;
        let mut thin = Some(isl.thin);
        for wi in order {
            let mut loops = std::mem::take(&mut walls[wi]);
            // Choose seams now that we know the nozzle position.
            while !loops.is_empty() {
                let (li, _) = loops
                    .iter()
                    .enumerate()
                    .map(|(li, l)| (li, nearest_point_dist(&l.points, pos)))
                    .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                    .unwrap();
                let mut l = loops.swap_remove(li);
                let sp = &seam_paint[isl.obj];
                set_seam(&mut l, isl.seam, pos, ctx.seam_x, i, sp.enforce.as_ref(), sp.block.as_ref());
                pos = l.last();
                out.paths.push(l);
            }
            if wi == 0 {
                out.paths.extend(order_nearest(thin.take().unwrap_or_default(), &mut pos));
            }
        }
        if let Some(t) = thin {
            out.paths.extend(order_nearest(t, &mut pos));
        }
        out.paths.extend(order_nearest(isl.gaps, &mut pos));
        // bridges keep their place at the front of the fills
        let (bridges, rest): (Vec<_>, Vec<_>) = isl.fills.into_iter().partition(|f| f.role == Role::Bridge);
        out.paths.extend(order_nearest(bridges, &mut pos));
        out.paths.extend(order_nearest(rest, &mut pos));
    }
    // Nothing may print so low that the nozzle drags on the belt.
    out.paths = merge_straight(clip_above(std::mem::take(&mut out.paths), MIN_NOZZLE_Y));
    out
}

/// Distance between the cross ribs of grid supports along the belt, mm.
const RIB_SPACING: f64 = 6.0;

fn support_paths(s: &Settings, t: &BeltTransform, sup: &SupportLayer, i: usize, z: f64) -> Vec<ExtrusionPath> {
    let p = &s.process;
    let w = p.line_width;
    let mut sp = Vec::new();
    let body = if sup.foot.is_empty() { sup.body.clone() } else { geom::difference(&geom::union(&sup.body, &sup.foot), &sup.interface) };
    if !body.is_empty() {
        let spacing = infill::spacing_for(p.support_density, w);
        let mut walls = |inset: f64| {
            for c in geom::simplify_shapes(&geom::offset(&body, -w * inset), 0.04).iter().flatten() {
                if c.len() >= 3 && geom::contour_length(c, true) > w * 2.0 {
                    sp.push(ExtrusionPath::new(Role::Support, c.clone(), true, w));
                }
            }
        };
        match p.support_style {
            SupportStyle::Grid => {
                // Fins up the gantry, a wall round them, and upright ribs
                // across them, so the fins cannot fold over sideways.
                walls(0.5);
                let region = geom::offset(&body, -w * 1.2);
                for l in infill::rectilinear(&region, FRAC_PI_2, spacing, true) {
                    sp.push(ExtrusionPath::new(Role::Support, l, false, w));
                }
                // An upright rib moves up the gantry by 1/cos θ per mm of belt.
                let pitch = RIB_SPACING / t.cos;
                for l in infill::rectilinear_phase(&region, 0.0, pitch, (z / t.cos).rem_euclid(pitch), false) {
                    sp.push(ExtrusionPath::new(Role::Support, l, false, w));
                }
            }
            SupportStyle::Tree => {
                // Branches are thin and stand alone: two walls each, which
                // makes the tips solid, and some infill inside the trunks.
                walls(0.5);
                walls(1.4);
                let inner = geom::offset(&body, -w * 2.1);
                let angle = if i % 2 == 0 { FRAC_PI_4 } else { -FRAC_PI_4 };
                for l in infill::rectilinear(&inner, angle, spacing.min(w * 4.0), true) {
                    sp.push(ExtrusionPath::new(Role::Support, l, false, w));
                }
            }
        }
    }
    if !sup.interface.is_empty() {
        // A loop round each interface area first: contact areas are often thin
        // strips along the part's edge, too narrow for straight fill lines,
        // and the loop is what the part's next line lands on.
        let rim = geom::offset(&sup.interface, -w * 0.5);
        for c in rim.iter().flatten() {
            if c.len() >= 3 && geom::contour_length(c, true) > w * 4.0 {
                sp.push(ExtrusionPath::new(Role::SupportInterface, c.clone(), true, w));
            }
        }
        let region = geom::offset(&sup.interface, -w * 1.4);
        for l in infill::rectilinear(&region, 0.0, w / 0.75, true) {
            sp.push(ExtrusionPath::new(Role::SupportInterface, l, false, w));
        }
    }
    order_supports(sp)
}

/// Nearest path next, starting each loop at the point nearest to the nozzle:
/// the walls of one branch follow each other without a hop.
fn order_supports(mut paths: Vec<ExtrusionPath>) -> Vec<ExtrusionPath> {
    let mut out = Vec::with_capacity(paths.len());
    let mut pos = [0.0, 0.0];
    while !paths.is_empty() {
        let mut best = (f64::MAX, 0, 0);
        for (i, p) in paths.iter().enumerate() {
            let last = p.points.len() - 1;
            for (j, q) in p.points.iter().enumerate() {
                if p.closed || j == 0 || j == last {
                    let d = dist(pos, *q);
                    if d < best.0 {
                        best = (d, i, j);
                    }
                }
            }
        }
        let mut p = paths.swap_remove(best.1);
        if p.closed {
            p.points.rotate_left(best.2);
        } else if best.2 > 0 {
            p.reverse();
        }
        pos = p.last();
        out.push(p);
    }
    out
}

/// One short line for a blob too small for walls: along its long axis,
/// through its centroid, as wide as the blob (clamped to min_w..max_w) and
/// as long as keeps the plastic equal to the blob's area. None if the blob
/// is narrower than `min_w` (nothing can print it).
pub(crate) fn dot_path(island: &Shapes, min_w: f64, max_w: f64) -> Option<ExtrusionPath> {
    let outline = island.first()?.first()?;
    let n = outline.len();
    if n < 3 {
        return None;
    }
    // Area, centroid and second moments of the outline polygon.
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    let (mut ixx, mut iyy, mut ixy) = (0.0, 0.0, 0.0);
    let o = outline[0];
    for i in 0..n {
        let (p, q) = (outline[i], outline[(i + 1) % n]);
        let (x0, y0, x1, y1) = (p[0] - o[0], p[1] - o[1], q[0] - o[0], q[1] - o[1]);
        let cr = x0 * y1 - x1 * y0;
        a += cr;
        cx += (x0 + x1) * cr;
        cy += (y0 + y1) * cr;
        ixx += (y0 * y0 + y0 * y1 + y1 * y1) * cr;
        iyy += (x0 * x0 + x0 * x1 + x1 * x1) * cr;
        ixy += (x0 * y1 + 2.0 * x0 * y0 + 2.0 * x1 * y1 + x1 * y0) * cr;
    }
    a *= 0.5;
    if a.abs() < 1e-9 {
        return None;
    }
    let (cx, cy) = (cx / (6.0 * a), cy / (6.0 * a));
    // Central moments; the long axis is where the spread is largest.
    let (ixx, iyy, ixy) = (ixx / 12.0 - a * cy * cy, iyy / 12.0 - a * cx * cx, ixy / 24.0 - a * cx * cy);
    let th = 0.5 * (2.0 * ixy).atan2(iyy - ixx);
    let (u, v) = ([th.cos(), th.sin()], [-th.sin(), th.cos()]);
    let (mut lo, mut hi, mut vlo, mut vhi) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for q in outline {
        let (dx, dy) = (q[0] - o[0] - cx, q[1] - o[1] - cy);
        let (s, t) = (dx * u[0] + dy * u[1], dx * v[0] + dy * v[1]);
        lo = lo.min(s);
        hi = hi.max(s);
        vlo = vlo.min(t);
        vhi = vhi.max(t);
    }
    let across = vhi - vlo;
    if across < min_w {
        return None;
    }
    let width = across.min(max_w);
    let len = (a.abs() / width).min(hi - lo).max(0.05);
    let c = [o[0] + cx, o[1] + cy];
    let h = 0.5 * len;
    let pts = vec![[c[0] - u[0] * h, c[1] - u[1] * h], [c[0] + u[0] * h, c[1] + u[1] * h]];
    Some(ExtrusionPath::new(Role::OuterWall, pts, false, width))
}

fn nearest_point_dist(pts: &[Point], p: Point) -> f64 {
    pts.iter().map(|q| dist(*q, p)).fold(f64::MAX, f64::min)
}

fn rectilinear_gap_fill(all: &Shapes, w: f64, initial: bool) -> Vec<ExtrusionPath> {
    let mut gaps = Vec::new();
    for shape in all {
        let sh = vec![shape.clone()];
        if geom::shapes_area(&sh) < w * w {
            continue;
        }
        let bb = geom::bbox(&sh);
        // fill across the gap's short direction
        let angle = if bb.max[0] - bb.min[0] > bb.max[1] - bb.min[1] { 0.0 } else { FRAC_PI_2 };
        let region = geom::offset(&sh, -w * 0.2);
        for l in infill::rectilinear(&region, angle + FRAC_PI_2, w * 0.9, true) {
            if geom::contour_length(&l, false) > w {
                let mut e = ExtrusionPath::new(Role::GapFill, l, false, w * 0.9);
                e.initial = initial;
                gaps.push(e);
            }
        }
    }
    gaps
}

/// Bridges: solid areas with nothing under them. Lines run in the direction
/// that lands the most of them on solid ground at both ends.
/// Solid fill of a region of line centres. Islands at most about eight
/// lines across, like the skin strips a tilted layer cuts from a level top
/// or bottom face, get lines that follow them (variable-width loops) rather
/// than short zig-zags across: far fewer turns, and no gaps where zig-zag
/// ends meet the walls. Wider islands get straight lines at `angle`.
fn solid_fill(region: &Shapes, role: Role, angle: f64, spacing: f64, w: f64, p: &ProcessSettings, initial: bool) -> Vec<ExtrusionPath> {
    const MAX_LOOPS: usize = 4;
    /// Narrow stretches smaller than this (mm²) are just corners.
    const NARROW_AREA: f64 = 2.0;
    let mut out = Vec::new();
    let mut wide: Shapes = Vec::new();
    for sh in region {
        // Typical width of the island's plastic (2·area/perimeter is the
        // width of a long strip), one line wider than its line centres.
        let one = vec![sh.clone()];
        let perim: f64 = sh.iter().map(|c| geom::contour_length(c, true)).sum();
        let width = if perim > 0.0 { 2.0 * geom::shapes_area(&one) / perim + spacing } else { f64::MAX };
        let count = if width > 2.0 * MAX_LOOPS as f64 * spacing {
            // Wide on average, but rings and odd shapes can still have
            // narrow stretches: straight lines running along one of those
            // leave a gap on each side. Loops follow them instead.
            let r = MAX_LOOPS as f64 * spacing;
            let fits = geom::offset(&geom::offset(&one, -r), r);
            if geom::shapes_area(&one) - geom::shapes_area(&fits) < NARROW_AREA {
                wide.push(sh.clone());
                continue;
            }
            MAX_LOOPS
        } else {
            // As many loops as fit across (two lines each), plus one for slack.
            ((width / (2.0 * spacing)).ceil() as usize + 1).clamp(1, MAX_LOOPS)
        };
        // The plastic of this island, reaching as far as straight lines would.
        let material = geom::offset(&one, spacing * 0.5);
        let wl = walls::variable_walls(
            &material,
            &walls::WallParams {
                count,
                w: spacing,
                wo: spacing,
                min_w: p.min_line_width.max(0.05),
                max_w: w * p.max_line_width_factor.max(1.0),
                thin_walls: true,
                gap_fill: true,
                initial,
            },
        );
        for mut e in wl.loops.into_iter().rev().flatten().chain(wl.thin).chain(wl.centre) {
            e.role = role;
            e.initial = initial;
            out.push(e);
        }
        // Anything the loops leave (a wide part of the island) gets lines.
        let rest = geom::offset(&wl.inner, -spacing * 0.5 + p.infill_wall_overlap * w);
        wide.extend(rest);
    }
    let lines = infill::rectilinear(&wide, angle, spacing, true);
    // Where the boundary runs nearly parallel to the lines, a sliver is left
    // between the last line and the wall: too thin for another line, too
    // thick to leave empty. Fill those with lines of their own width.
    if !lines.is_empty() {
        let plastic = geom::offset(&wide, spacing * 0.5);
        let left = geom::opening(&geom::difference(&plastic, &geom::stroke(&lines, spacing)), spacing * 0.2);
        for sh in left {
            let one = vec![sh];
            if geom::shapes_area(&one) < spacing * spacing {
                continue;
            }
            let wl = walls::variable_walls(
                &one,
                &walls::WallParams {
                    count: 1,
                    w: spacing,
                    wo: spacing,
                    min_w: p.min_line_width.max(0.05),
                    max_w: w * p.max_line_width_factor.max(1.0),
                    thin_walls: true,
                    gap_fill: true,
                    initial,
                },
            );
            for mut e in wl.thin.into_iter().chain(wl.centre) {
                e.role = role;
                e.initial = initial;
                out.push(e);
            }
        }
    }
    for l in lines {
        let mut e = ExtrusionPath::new(role, l, false, w);
        e.initial = initial;
        out.push(e);
    }
    out
}

fn bridges(solid: &Shapes, fill_area: &Shapes, regions: &LayerRegions, s: &Settings, w: f64) -> (Vec<ExtrusionPath>, Shapes) {
    let p = &s.process;
    let Some(anchor) = &regions.prev_grid else { return (Vec::new(), Vec::new()) };
    if solid.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let unsupported = geom::difference(solid, &geom::offset(&regions.prev, w * 0.25));
    let unsupported = geom::opening(&unsupported, w * 0.75);
    let d = s.printer.nozzle_diameter;
    let mut paths = Vec::new();
    let mut covered: Vec<Shapes> = Vec::new();
    for sh in unsupported {
        let one = vec![sh];
        if geom::shapes_area(&one) < 4.0 * w * w {
            continue;
        }
        // Lines reach past the gap onto whatever holds them up (walls or infill).
        let region = geom::intersection(&geom::offset(&one, w * 1.5), fill_area);
        if region.is_empty() {
            continue;
        }
        let mut best = (f64::MIN, 0.0);
        for k in 0..12 {
            let angle = k as f64 * std::f64::consts::PI / 12.0;
            let segs = geom::scanline_fill(&region, angle, d * 2.0, 0.5);
            let (mut anchored, mut total, mut count) = (0.0, 0.0, 0usize);
            for sg in &segs {
                let len = dist(sg[0], sg[1]);
                if len < 1e-6 {
                    continue;
                }
                let u = [(sg[1][0] - sg[0][0]) / len, (sg[1][1] - sg[0][1]) / len];
                let inset = (w * 0.3).min(len * 0.5);
                let a = [sg[0][0] + u[0] * inset, sg[0][1] + u[1] * inset];
                let b = [sg[1][0] - u[0] * inset, sg[1][1] - u[1] * inset];
                if anchor.contains(a) && anchor.contains(b) {
                    anchored += len;
                }
                total += len;
                count += 1;
            }
            if count == 0 {
                continue;
            }
            // mostly anchored, then shortest spans
            let score = anchored / total - 0.002 * (total / count as f64);
            if score > best.0 {
                best = (score, angle);
            }
        }
        for l in infill::rectilinear(&region, best.1, d, true) {
            let mut e = ExtrusionPath::new(Role::Bridge, l, false, d);
            e.flow = p.bridge_flow;
            paths.push(e);
        }
        covered.push(region);
    }
    (paths, geom::union_all(&covered))
}

/// Fixed-width walls: plain inward offsets, with straight-line gap fill.
fn fixed_walls(
    p: &ProcessSettings,
    island: &Shapes,
    w: f64,
    wo: f64,
    initial: bool,
) -> (Vec<Vec<ExtrusionPath>>, Vec<ExtrusionPath>, Vec<ExtrusionPath>, Shapes) {
    let mut walls: Vec<Vec<ExtrusionPath>> = Vec::new();
    let mut gap_regions: Vec<Shapes> = Vec::new();
    let mut thin_regions: Vec<Shapes> = Vec::new();
    let mut edge = island.clone();
    for k in 0..p.wall_count.max(1) as usize {
        let wk = if k == 0 { wo } else { w };
        let wanted = p.gap_fill || (k == 0 && p.thin_walls);
        let centre = geom::offset(&edge, -wk / 2.0);
        if centre.is_empty() {
            if wanted {
                if k == 0 { thin_regions.push(edge.clone()) } else { gap_regions.push(edge.clone()) }
            }
            edge = Vec::new();
            break;
        }
        if wanted {
            // Parts of `edge` this wall cannot reach (too thin for a full line).
            let reach = geom::offset(&centre, wk / 2.0 + 0.01);
            let missed = geom::difference(&edge, &reach);
            if !missed.is_empty() {
                if k == 0 { thin_regions.push(missed) } else { gap_regions.push(missed) }
            }
        }
        let mut loops = Vec::new();
        for c in centre.iter().flatten() {
            let mut c = geom::simplify_closed(c, 0.01);
            if c.len() < 3 {
                continue;
            }
            if geom::signed_area(&c) < 0.0 {
                c.reverse(); // print every loop counter-clockwise
            }
            let mut path = ExtrusionPath::new(
                if k == 0 { Role::OuterWall } else { Role::InnerWall },
                c,
                true,
                wk,
            );
            path.initial = initial;
            loops.push(path);
        }
        walls.push(loops);
        edge = geom::offset(&centre, -wk / 2.0);
        if edge.is_empty() {
            break;
        }
    }
    // --- thin walls and gap fill ---
    let thin = Vec::new();
    let mut gaps = Vec::new();
    if !thin_regions.is_empty() {
        let all = geom::union_all(&thin_regions);
        gaps.extend(rectilinear_gap_fill(&geom::opening(&all, w * 0.12), w, initial));
    }
    if !gap_regions.is_empty() {
        let all = geom::union_all(&gap_regions);
        gaps.extend(rectilinear_gap_fill(&geom::opening(&all, w * 0.12), w, initial));
    }

    (walls, thin, gaps, edge)
}

/// Flag the segments of an outer wall that hang out past the layer below.
fn mark_overhangs(path: &mut ExtrusionPath, g: &EdgeGrid) {
    let pts = &path.points;
    let n = pts.len();
    let flags: Vec<bool> = (0..n)
        .map(|j| {
            let a = pts[j];
            let b = pts[(j + 1) % n];
            !g.contains([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
        })
        .collect();
    path.overhang = if flags.iter().any(|f| *f) { Some(flags) } else { None };
}

fn build_island(obj: &ObjectLayers, t: &BeltTransform, i: usize, regions: &LayerRegions, island: Shapes) -> Island {
    let s = &obj.s;
    let p = &s.process;
    let n_init = p.initial_layers.max(1) as i64;
    let back = i as i64 - n_init;
    let initial = if back < 0 {
        true
    } else {
        let earlier = &obj.slices[back as usize].shapes;
        let ov = geom::intersection(&island, earlier);
        geom::shapes_area(&ov) < 0.02 * geom::shapes_area(&island)
    };
    let w = if initial { p.first_layer_width } else { p.line_width };
    let wo = if initial { p.first_layer_width } else { p.outer_wall_width };
    let variable = p.variable_width;

    // --- walls ---
    let (mut walls, thin, gaps, edge) = if variable {
        let wl = walls::variable_walls(
            &island,
            &walls::WallParams {
                count: p.wall_count.max(1) as usize,
                w,
                wo,
                min_w: p.min_line_width.max(0.05),
                max_w: w * p.max_line_width_factor.max(1.0),
                thin_walls: p.thin_walls,
                gap_fill: p.gap_fill,
                initial,
            },
        );
        (wl.loops, wl.thin, wl.centre, wl.inner)
    } else {
        fixed_walls(p, &island, w, wo, initial)
    };
    // A cross-section too small for a loop and too round for a centre line
    // (a thin pin cut by a tilted layer) would otherwise print nothing.
    let mut thin = thin;
    if walls.iter().all(|r| r.is_empty()) && thin.is_empty() && gaps.is_empty() {
        if let Some(mut dot) = dot_path(&island, p.min_line_width.max(0.05), w * p.max_line_width_factor.max(1.0)) {
            dot.initial = initial;
            thin.push(dot);
        }
    }
    if p.fuzzy_skin && !initial {
        if let Some(outer) = walls.first_mut() {
            for (k, path) in outer.iter_mut().enumerate() {
                fuzzify(path, p.fuzzy_thickness, p.fuzzy_point_distance, (i as u64) << 20 ^ k as u64);
            }
        }
    }
    if let (Some(outer), Some(g)) = (walls.first_mut(), &regions.prev_grid) {
        for path in outer.iter_mut() {
            mark_overhangs(path, g);
        }
    }

    // --- skins and infill ---
    let mut fills = Vec::new();
    if !edge.is_empty() {
        let overlap = p.infill_wall_overlap * w;
        let fill_area = geom::offset(&edge, -w / 2.0 + overlap);
        let mut solid = geom::difference(&edge, &regions.cover);
        solid = geom::opening(&solid, w * 0.4);
        let mut sparse = geom::difference(&edge, &geom::offset(&solid, w));
        // Tiny sparse pockets print better solid.
        let min_sparse = (infill::spacing_for(p.infill_density, w) * 1.5).powi(2);
        let (small, big): (Shapes, Shapes) =
            sparse.drain(..).partition(|sh| geom::shapes_area(&vec![sh.clone()]) < min_sparse);
        sparse = big;
        if !small.is_empty() {
            solid = geom::union(&solid, &small);
        }
        if p.infill_density <= 0.001 {
            sparse.clear();
        }
        if p.infill_density >= 0.999 {
            // All of it solid, as one region: joining the two parts would
            // leave out the band between them and fill them separately.
            solid = edge.clone();
            sparse.clear();
        }
        let mut solid_clip = geom::intersection(&fill_area, &geom::offset(&solid, overlap));
        let mut bridged: Shapes = Vec::new();
        if p.bridge_detection && !initial {
            let (b, covered) = bridges(&solid_clip, &fill_area, regions, s, w);
            if !b.is_empty() {
                fills.extend(b);
                bridged = geom::offset(&covered, w * 0.1);
                solid_clip = geom::difference(&solid_clip, &bridged);
            }
        }
        let top_clip = geom::intersection(&solid_clip, &regions.top_exposed);
        let top_clip = geom::opening(&top_clip, w * 0.5);
        let solid_rest = geom::difference(&solid_clip, &top_clip);
        let angle = if i % 2 == 0 { FRAC_PI_4 } else { -FRAC_PI_4 };
        fills.extend(solid_fill(&solid_rest, Role::SolidInfill, angle, w, w, p, initial));
        fills.extend(solid_fill(&top_clip, Role::TopSolid, angle, w * 0.98, w, p, initial));
        if p.ironing && !top_clip.is_empty() {
            let iron_region = geom::offset(&top_clip, -w * 0.5);
            for l in infill::rectilinear(&iron_region, angle + FRAC_PI_2, 0.12, true) {
                let mut e = ExtrusionPath::new(Role::Ironing, l, false, w);
                e.flow = p.ironing_flow;
                fills.push(e);
            }
        }
        if !sparse.is_empty() {
            let mut sparse_clip = geom::intersection(&fill_area, &sparse);
            if !bridged.is_empty() {
                sparse_clip = geom::difference(&sparse_clip, &bridged);
            }
            let spacing = infill::spacing_for(p.infill_density, w);
            let lines = match p.infill_pattern {
                InfillPattern::Rectilinear => infill::rectilinear(&sparse_clip, angle, spacing, true),
                InfillPattern::Grid => {
                    let mut v = infill::rectilinear(&sparse_clip, FRAC_PI_4, spacing * 2.0, false);
                    v.extend(infill::rectilinear(&sparse_clip, -FRAC_PI_4, spacing * 2.0, false));
                    v
                }
                InfillPattern::Gyroid => infill::gyroid(&sparse_clip, obj.slices[i].z, spacing),
                InfillPattern::Honeycomb => honeycomb(&sparse_clip, spacing, i),
                InfillPattern::Cubic => infill::cubic(&sparse_clip, obj.slices[i].z * t.sin, spacing * 3.0),
                InfillPattern::AdaptiveCubic => {
                    adaptive_cubic(obj, t, i, &sparse_clip, &regions.top_exposed, spacing * 3.0, w)
                }
                InfillPattern::Lightning => match obj.lightning.get(i) {
                    Some(lines) if !lines.is_empty() => {
                        let g = EdgeGrid::new(&geom::offset(&sparse_clip, w * 0.3), (spacing * 2.0).max(1.0));
                        lines.iter().flat_map(|l| g.clip_polyline(l)).collect()
                    }
                    _ => Vec::new(),
                },
            };
            for l in lines {
                let mut e = ExtrusionPath::new(Role::SparseInfill, l, false, w);
                e.initial = initial;
                if p.wavy_infill && !initial {
                    e.wave = Some([p.wavy_infill_amplitude.clamp(0.0, 0.5), p.wavy_infill_wavelength.max(2.0)]);
                }
                fills.push(e);
            }
        }
    }

    let bb = geom::bbox(&island);
    Island {
        walls,
        thin,
        gaps,
        fills,
        centre: [(bb.min[0] + bb.max[0]) * 0.5, (bb.min[1] + bb.max[1]) * 0.5],
        wall_order: p.wall_order,
        seam: p.seam,
        obj: 0,
    }
}

/// Adaptive cubic: full density near walls and top/bottom skins, then half
/// and a quarter density deeper inside. Sparser lines are every other line
/// of the denser set, so they join up at the borders.
fn adaptive_cubic(
    obj: &ObjectLayers,
    t: &BeltTransform,
    i: usize,
    region: &Shapes,
    top: &Shapes,
    spacing: f64,
    w: f64,
) -> Vec<Vec<Point>> {
    let z = obj.slices[i].z * t.sin;
    let mut out = Vec::new();
    let mut rest = region.clone();
    // How deep a point is: distance to the layer's walls, and how many
    // layers above and below still contain it.
    for level in 1..=2 {
        let d = spacing * level as f64;
        let k = (d / obj.s.process.layer_height.max(0.05)).ceil() as i64;
        let ii = i as i64;
        // Layers d above and below (and halfway), moved into this layer's
        // frame: on a belt, stacked layers shift along the gantry.
        let mut core: Shapes = obj.slices[i].shapes.clone();
        for j in [ii - k, ii - k / 2, ii + k / 2, ii + k] {
            if j < 0 || j as usize >= obj.slices.len() {
                core.clear();
                break;
            }
            let sl = &obj.slices[j as usize];
            let moved = geom::translate(&sl.shapes, 0.0, t.normal_shift_dz(obj.slices[i].z - sl.z));
            core = geom::intersection(&core, &moved);
            if core.is_empty() {
                break;
            }
        }
        if core.is_empty() {
            break;
        }
        core = geom::offset(&core, -d);
        core = geom::difference(&core, &geom::offset(top, d));
        let core = geom::intersection(&rest, &core);
        let core = geom::opening(&core, w);
        if core.is_empty() {
            break;
        }
        let band = geom::difference(&rest, &core);
        out.extend(infill::cubic(&band, z, spacing * (1 << (level - 1)) as f64));
        rest = core;
    }
    out.extend(infill::cubic(&rest, z, spacing * if out.is_empty() { 1.0 } else { 4.0 }));
    out
}

/// Make an outer wall wander randomly in and out (fuzzy skin).
fn fuzzify(path: &mut ExtrusionPath, thickness: f64, step: f64, seed: u64) {
    let pts = &path.points;
    let n = pts.len();
    if n < 3 || thickness <= 0.0 || step <= 0.05 {
        return;
    }
    let mut rng = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut out = Vec::new();
    let mut widths = Vec::new();
    let mut carry = step * next(); // don't start every loop on the same pattern
    for j in 0..n {
        let a = pts[j];
        let b = pts[(j + 1) % n];
        let d = dist(a, b);
        if d < 1e-9 {
            continue;
        }
        let (ux, uy) = ((b[0] - a[0]) / d, (b[1] - a[1]) / d);
        let mut s = carry;
        while s < d {
            let off = (next() - 0.5) * thickness;
            out.push([a[0] + ux * s + uy * off, a[1] + uy * s - ux * off]);
            if let Some(wv) = &path.widths {
                let (wa, wb) = (wv[j], wv[(j + 1) % n]);
                widths.push(wa + (wb - wa) * s / d);
            }
            s += step * (0.75 + 0.5 * next());
        }
        carry = s - d;
    }
    if out.len() >= 3 {
        path.points = out;
        path.overhang = None;
        if path.widths.is_some() {
            path.widths = Some(widths);
        }
    }
}

/// 2D honeycomb (stacked hexagon zig-zags), clipped to the region.
fn honeycomb(region: &Shapes, spacing: f64, layer: usize) -> Vec<Vec<Point>> {
    let bb = geom::bbox(region);
    if bb.is_empty() {
        return Vec::new();
    }
    let a = spacing * 1.2; // hexagon side
    let dx = a * 3f64.sqrt() / 2.0;
    let mut lines = Vec::new();
    let flip = layer % 2 == 1;
    let mut row = 0;
    let mut y = bb.min[1] - a;
    while y < bb.max[1] + a {
        let mut pl = Vec::new();
        let mut x = bb.min[0] - 2.0 * dx;
        let mut k = 0;
        while x < bb.max[0] + 2.0 * dx {
            let off = if (k + row) % 2 == 0 { 0.0 } else { a * 0.5 };
            let yy = if flip { y + a * 0.5 - off } else { y + off };
            pl.push([x, yy]);
            x += dx;
            k += 1;
        }
        lines.push(pl);
        y += a * 1.5;
        row += 1;
    }
    let grid = EdgeGrid::new(region, (spacing * 2.0).max(1.0));
    lines.iter().flat_map(|l| grid.clip_polyline(l)).collect()
}

/// Add a vertex inside `g` on segments that pass through it but have no
/// vertex there (so a painted seam on a long straight wall can be used).
fn add_points_in(path: &mut ExtrusionPath, g: &EdgeGrid) {
    let n = path.points.len();
    if path.points.iter().any(|q| g.contains(*q)) {
        return;
    }
    let mut j = 0;
    let mut added = 0;
    while j < path.points.len() && added < 8 {
        let m = path.points.len();
        let a = path.points[j];
        let b = path.points[(j + 1) % m];
        let hit = [0.5, 0.25, 0.75, 0.125, 0.375, 0.625, 0.875]
            .into_iter()
            .find(|&t| g.contains([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]));
        if let Some(t) = hit {
            path.points.insert(j + 1, [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            if let Some(wv) = path.widths.as_mut() {
                let (wa, wb) = (wv[j], wv[(j + 1) % m]);
                wv.insert(j + 1, wa + (wb - wa) * t);
            }
            if let Some(o) = path.overhang.as_mut() {
                let f = o[j];
                o.insert(j + 1, f);
            }
            added += 1;
            j += 1;
        }
        j += 1;
    }
    let _ = n;
}

/// Rotate a closed loop so it starts at the chosen seam vertex.
fn set_seam(
    path: &mut ExtrusionPath,
    mode: SeamMode,
    pos: Point,
    seam_x: f64,
    layer: usize,
    enforce: Option<&EdgeGrid>,
    block: Option<&EdgeGrid>,
) {
    if path.points.len() < 3 {
        return;
    }
    if let Some(g) = enforce {
        add_points_in(path, g);
    }
    let pts = &path.points;
    let n = pts.len();
    // Painted seams: only vertices on "seam here" paint, never on "no seam".
    let allowed: Vec<usize> = (0..n).filter(|&j| block.map_or(true, |g| !g.contains(pts[j]))).collect();
    let preferred: Vec<usize> = match enforce {
        Some(g) => allowed.iter().copied().filter(|&j| g.contains(pts[j])).collect(),
        None => Vec::new(),
    };
    let cand: Vec<usize> = if !preferred.is_empty() {
        preferred
    } else if !allowed.is_empty() {
        allowed
    } else {
        (0..n).collect()
    };
    let bb = {
        let mut b = geom::BBox::empty();
        for q in pts {
            b.add(*q);
        }
        b
    };
    let target = [seam_x, (bb.min[1] + bb.max[1]) * 0.5];
    let concavity = |j: usize| -> f64 {
        let a = pts[(j + n - 1) % n];
        let b = pts[j];
        let c = pts[(j + 1) % n];
        let u = [b[0] - a[0], b[1] - a[1]];
        let v = [c[0] - b[0], c[1] - b[1]];
        let cr = u[0] * v[1] - u[1] * v[0];
        let dt = u[0] * v[0] + u[1] * v[1];
        let ang = cr.atan2(dt); // turn angle; negative = concave for CCW loops
        if ang < 0.0 { (-ang / 1.2).min(1.0) } else { -(ang / 3.0).min(0.3) }
    };
    let best = match mode {
        SeamMode::Nearest => cand
            .iter()
            .copied()
            .min_by(|&a, &b| {
                let ca = dist(pts[a], pos) * (1.0 - 0.3 * concavity(a));
                let cb = dist(pts[b], pos) * (1.0 - 0.3 * concavity(b));
                ca.partial_cmp(&cb).unwrap()
            })
            .unwrap(),
        SeamMode::Aligned => {
            let span = (bb.max[0] - bb.min[0]).max(bb.max[1] - bb.min[1]).max(1.0);
            cand.iter()
                .copied()
                .min_by(|&a, &b| {
                    let ca = dist(pts[a], target) - 0.25 * span * concavity(a);
                    let cb = dist(pts[b], target) - 0.25 * span * concavity(b);
                    ca.partial_cmp(&cb).unwrap()
                })
                .unwrap()
        }
        SeamMode::Random => {
            let mut h = (layer as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ (n as u64);
            h ^= h >> 31;
            cand[(h % cand.len() as u64) as usize]
        }
    };
    path.points.rotate_left(best);
    if let Some(o) = path.overhang.as_mut() {
        o.rotate_left(best);
    }
    if let Some(w) = path.widths.as_mut() {
        w.rotate_left(best);
    }
}
