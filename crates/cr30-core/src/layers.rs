//! Per-layer toolpath generation: walls, gap fill, skins, infill, ironing.

use crate::belt::BeltTransform;
use crate::geom::{self, dist, EdgeGrid, Point, Shapes};
use crate::infill;
use crate::medial;
use crate::paths::{order_nearest, ExtrusionPath, LayerPaths, Role};
use crate::settings::{InfillPattern, ProcessSettings, SeamMode, Settings, SupportStyle, WallOrder};
use crate::slice::LayerSlice;
use crate::support::SupportLayer;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// One object on the plate, sliced on the shared layer plan.
pub struct ObjectLayers {
    /// Effective settings (process profile + the object's overrides).
    pub s: Settings,
    pub slices: Vec<LayerSlice>,
}

pub struct LayerCtx<'a> {
    /// Plate-wide settings (supports, speeds).
    pub s: &'a Settings,
    pub t: BeltTransform,
    pub objects: &'a [ObjectLayers],
    pub supports: &'a [SupportLayer],
    /// Seam target X (to the right of every part) for aligned seams.
    pub seam_x: f64,
}

/// Regions shared by all islands of one object in a layer.
struct LayerRegions {
    /// Area that needs no solid skin (covered above, below and along the gantry).
    cover: Shapes,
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

fn layer_regions(s: &Settings, t: &BeltTransform, slices: &[LayerSlice], i: usize) -> LayerRegions {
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
}

pub fn build_layer(ctx: &LayerCtx, i: usize) -> LayerPaths {
    let s = ctx.s;
    let p = &s.process;
    let first = ctx.objects.first().and_then(|o| o.slices.get(i));
    let (z, height, step) = first.map(|l| (l.z, l.height, l.step)).unwrap_or((0.0, p.layer_height, 0.0));
    let mut out = LayerPaths { index: i, z, height, step, paths: Vec::new() };

    // Supports first: they hold up what we print next.
    if let Some(sup) = ctx.supports.get(i) {
        out.paths.extend(support_paths(s, sup, i));
    }

    let mut islands: Vec<Island> = Vec::new();
    for obj in ctx.objects {
        let Some(sl) = obj.slices.get(i) else { continue };
        if sl.shapes.is_empty() {
            continue;
        }
        let regions = layer_regions(&obj.s, &ctx.t, &obj.slices, i);
        for shape in &sl.shapes {
            islands.push(build_island(obj, ctx.seam_x, i, &regions, vec![shape.clone()]));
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
                set_seam(&mut l, isl.seam, pos, ctx.seam_x, i);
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
    out
}

fn support_paths(s: &Settings, sup: &SupportLayer, i: usize) -> Vec<ExtrusionPath> {
    let p = &s.process;
    let w = p.line_width;
    let mut sp = Vec::new();
    if !sup.body.is_empty() {
        let spacing = infill::spacing_for(p.support_density, w);
        match p.support_style {
            SupportStyle::Grid => {
                let region = geom::offset(&sup.body, -w * 0.5);
                for l in infill::rectilinear(&region, FRAC_PI_2, spacing, true) {
                    sp.push(ExtrusionPath::new(Role::Support, l, false, w));
                }
            }
            SupportStyle::Tree => {
                // Branches are thin: give each a wall so it stands up, and a
                // little infill inside the thick trunks.
                let wall = geom::offset(&sup.body, -w * 0.5);
                for c in wall.iter().flatten() {
                    if c.len() >= 3 {
                        sp.push(ExtrusionPath::new(Role::Support, c.clone(), true, w));
                    }
                }
                let inner = geom::offset(&sup.body, -w * 1.2);
                let angle = if i % 2 == 0 { FRAC_PI_4 } else { -FRAC_PI_4 };
                for l in infill::rectilinear(&inner, angle, spacing.min(w * 4.0), true) {
                    sp.push(ExtrusionPath::new(Role::Support, l, false, w));
                }
            }
        }
    }
    if !sup.interface.is_empty() {
        let region = geom::offset(&sup.interface, -w * 0.5);
        for l in infill::rectilinear(&region, 0.0, w / 0.75, true) {
            sp.push(ExtrusionPath::new(Role::SupportInterface, l, false, w));
        }
    }
    let mut pos = [0.0, 0.0];
    order_nearest(sp, &mut pos)
}

fn nearest_point_dist(pts: &[Point], p: Point) -> f64 {
    pts.iter().map(|q| dist(*q, p)).fold(f64::MAX, f64::min)
}

/// Centre lines of thin regions, each with its own width along its length.
fn variable_width_lines(region: &Shapes, p: &ProcessSettings, w: f64, role: Role, initial: bool) -> Vec<ExtrusionPath> {
    if region.is_empty() {
        return Vec::new();
    }
    let sample = (w * 0.2).clamp(0.04, 0.1);
    let lines = medial::medial_axis(region, sample);
    let lines = medial::printable(lines, p.min_line_width.max(0.05), w * p.max_line_width_factor.max(1.0), w);
    lines
        .into_iter()
        .map(|l| {
            let mut e = ExtrusionPath::variable(role, l.points, l.widths);
            e.initial = initial;
            e
        })
        .collect()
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

fn build_island(obj: &ObjectLayers, seam_x: f64, i: usize, regions: &LayerRegions, island: Shapes) -> Island {
    let s = &obj.s;
    let p = &s.process;
    let _ = seam_x;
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
    let mut walls: Vec<Vec<ExtrusionPath>> = Vec::new();
    let mut gap_regions: Vec<Shapes> = Vec::new();
    let mut thin_regions: Vec<Shapes> = Vec::new();
    let mut edge = island.clone();
    for k in 0..p.wall_count.max(1) as usize {
        let wk = if k == 0 { wo } else { w };
        let wanted = p.gap_fill || (k == 0 && p.thin_walls);
        // A loop needs room for two lines side by side. Where the region is
        // narrower than that, a loop would overlap itself; with variable
        // width on, those parts get one centre line of the right width instead.
        let centre = if variable && wanted {
            geom::offset(&geom::offset(&edge, -wk * 0.98), wk * 0.48)
        } else {
            geom::offset(&edge, -wk / 2.0)
        };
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
            if k == 0 {
                if let Some(g) = &regions.prev_grid {
                    let pts = &path.points;
                    let n = pts.len();
                    let flags: Vec<bool> = (0..n)
                        .map(|j| {
                            let a = pts[j];
                            let b = pts[(j + 1) % n];
                            !g.contains([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
                        })
                        .collect();
                    if flags.iter().any(|f| *f) {
                        path.overhang = Some(flags);
                    }
                }
            }
            loops.push(path);
        }
        walls.push(loops);
        edge = geom::offset(&centre, -wk / 2.0);
        if edge.is_empty() {
            break;
        }
    }
    // Necks inside the innermost wall too narrow for infill lines.
    if p.gap_fill && variable && !edge.is_empty() {
        let opened = geom::opening(&edge, w * 0.5);
        let necks = geom::difference(&edge, &opened);
        if !necks.is_empty() {
            gap_regions.push(necks);
        }
        edge = opened;
    }

    // --- thin walls and gap fill ---
    let mut thin = Vec::new();
    let mut gaps = Vec::new();
    if !thin_regions.is_empty() {
        let all = geom::union_all(&thin_regions);
        if variable {
            thin = variable_width_lines(&all, p, wo, Role::OuterWall, initial);
        } else {
            gaps.extend(rectilinear_gap_fill(&geom::opening(&all, w * 0.12), w, initial));
        }
    }
    if !gap_regions.is_empty() {
        let all = geom::union_all(&gap_regions);
        if variable {
            gaps.extend(variable_width_lines(&all, p, w, Role::GapFill, initial));
        } else {
            gaps.extend(rectilinear_gap_fill(&geom::opening(&all, w * 0.12), w, initial));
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
            solid = geom::union(&solid, &sparse);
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
        for l in infill::rectilinear(&solid_rest, angle, w, true) {
            let mut e = ExtrusionPath::new(Role::SolidInfill, l, false, w);
            e.initial = initial;
            fills.push(e);
        }
        for l in infill::rectilinear(&top_clip, angle, w * 0.98, true) {
            let mut e = ExtrusionPath::new(Role::TopSolid, l, false, w);
            e.initial = initial;
            fills.push(e);
        }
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
            };
            for l in lines {
                let mut e = ExtrusionPath::new(Role::SparseInfill, l, false, w);
                e.initial = initial;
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

/// Rotate a closed loop so it starts at the chosen seam vertex.
fn set_seam(path: &mut ExtrusionPath, mode: SeamMode, pos: Point, seam_x: f64, layer: usize) {
    let pts = &path.points;
    let n = pts.len();
    if n < 3 {
        return;
    }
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
        SeamMode::Nearest => (0..n)
            .min_by(|&a, &b| {
                let ca = dist(pts[a], pos) * (1.0 - 0.3 * concavity(a));
                let cb = dist(pts[b], pos) * (1.0 - 0.3 * concavity(b));
                ca.partial_cmp(&cb).unwrap()
            })
            .unwrap(),
        SeamMode::Aligned => {
            let span = (bb.max[0] - bb.min[0]).max(bb.max[1] - bb.min[1]).max(1.0);
            (0..n)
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
            (h % n as u64) as usize
        }
    };
    path.points.rotate_left(best);
    if let Some(o) = path.overhang.as_mut() {
        o.rotate_left(best);
    }
}
