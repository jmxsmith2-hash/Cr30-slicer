//! Variable-width walls, in the spirit of Arachne.
//!
//! Where a wall section is thick enough, the walls are printed at their
//! normal widths with infill inside. Where it is thinner than the walls plus
//! a strip of infill, the number of lines across it follows its local
//! thickness (`round(T / w)`) and the thickness is shared evenly between
//! them, so the lines meet without gaps or overlaps. Loops are moved and
//! widened or narrowed vertex by vertex; an odd line count gets one centre
//! line along the medial axis.

use crate::geom::{self, EdgeGrid, Point, Shapes};
use crate::medial::{self, MedialLine};
use crate::paths::{ExtrusionPath, Role};

/// Centre lines between loops only where the two sides meet at under 30°
/// (thickness T changes by at most 2·sin(15°) per mm along the axis).
const MAX_SLOPE: f64 = 0.52;

pub struct WallParams {
    pub count: usize,
    /// Inner wall width.
    pub w: f64,
    /// Outer wall width.
    pub wo: f64,
    pub min_w: f64,
    pub max_w: f64,
    pub thin_walls: bool,
    pub gap_fill: bool,
    pub initial: bool,
}

pub struct Walls {
    /// Loops by wall index (0 = outer).
    pub loops: Vec<Vec<ExtrusionPath>>,
    /// Single-line walls (sections only one line wide), printed with the outer wall.
    pub thin: Vec<ExtrusionPath>,
    /// Centre lines between loops where an odd number of lines fits.
    pub centre: Vec<ExtrusionPath>,
    /// What is left inside the walls for skins and infill.
    pub inner: Shapes,
}

struct Ctx<'a> {
    wp: &'a WallParams,
    n: usize,
    grid: EdgeGrid,
    thick_t: f64,
    max_ray: f64,
    /// Surroundings of the thin sections; loops elsewhere keep their width.
    near: Option<EdgeGrid>,
    /// Where each loop's centre line can run: the island shrunk by loop k's
    /// reach. Loop k exists only inside `inside[k]`.
    inside: Vec<EdgeGrid>,
    /// Where infill gets room of its own (thick enough for walls plus 1.5
    /// lines). Thicker than that but outside it (the offset vanished at
    /// exactly that thickness), the walls fill it all.
    opened: EdgeGrid,
}

/// How many lines share thickness `t` across the part at `mid` (a point
/// half-way across). Rounding says an even count needs loops reaching the
/// middle, but exactly where the thickness allows it the offset for that
/// loop vanishes; the loops that are really there decide, and one line less
/// (with a centre line) fills the rest. Without this, parts exactly 1.5,
/// 3.5, 5.5... lines thick got no plastic down the middle.
fn lines_at(c: &Ctx, mid: Point, t: f64, lo: usize, hi: usize) -> usize {
    // (A hair below the half-way point, so a thickness of exactly n.5
    // lines is decided the same way wherever it is measured.)
    let mut nb = ((t / c.wp.w - 1e-6).round() as usize).clamp(1, hi);
    if nb % 2 == 0 && !c.inside.get(nb / 2 - 1).is_some_and(|g| g.contains(mid)) {
        nb -= 1;
    }
    nb.clamp(lo, hi)
}

/// Local thickness across a loop at `p`, measured along the loop normal.
/// Returns (distance to the boundary on the wall side, total thickness).
fn thickness(c: &Ctx, p: Point, u: Point) -> Option<(f64, f64)> {
    if !c.near.as_ref().is_some_and(|g| g.contains(p)) {
        return None;
    }
    let l0 = c.grid.ray_hit(p, u, c.max_ray)?;
    let l1 = c.grid.ray_hit(p, [-u[0], -u[1]], c.max_ray)?;
    let t = l0 + l1;
    if t >= c.thick_t {
        let off = l0 - 0.5 * t;
        if c.opened.contains([p[0] + u[0] * off, p[1] + u[1] * off]) {
            return None;
        }
    }
    Some((l0, t))
}

fn unit(v: Point) -> Point {
    let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if l < 1e-12 { [1.0, 0.0] } else { [v[0] / l, v[1] / l] }
}

/// Direction from a loop point towards the part's boundary, for a CCW loop.
fn wall_side(tangent: Point, hole: bool) -> Point {
    // Outer contours have the boundary on the right, holes on the left.
    if hole { [-tangent[1], tangent[0]] } else { [tangent[1], -tangent[0]] }
}

fn vertex_tangent(pts: &[Point], j: usize) -> Point {
    let n = pts.len();
    let a = pts[(j + n - 1) % n];
    let b = pts[(j + 1) % n];
    unit([b[0] - a[0], b[1] - a[1]])
}

pub fn variable_walls(island: &Shapes, wp: &WallParams) -> Walls {
    let n = wp.count.max(1);
    let (w, wo) = (wp.w, wp.wo);
    let wall_total = wo + (n - 1) as f64 * w;
    // Infill gets its own space only where at least 1.5 lines of it fit.
    let thick_r = wall_total + 0.75 * w;
    let core = geom::offset(island, -thick_r);
    // Back out to the island. (Sharp tips of the core are cut off by the
    // offset, not mitred far past where infill fits: a tapered fin once got
    // no centre line there.)
    let opened = geom::offset(&core, thick_r);
    let inner = geom::offset(&core, 0.75 * w);
    // Where the part is too thin for walls plus infill. Hairline slivers
    // left by polygon round-off are not thin sections.
    let thin_zone: Shapes = geom::opening(&geom::difference(island, &opened), 0.01)
        .into_iter()
        .filter(|sh| geom::shapes_area(&vec![sh.clone()]) > 1e-3)
        .collect();
    let near = if thin_zone.is_empty() {
        None
    } else {
        Some(EdgeGrid::new(&geom::offset(&thin_zone, thick_r + w), (w * 4.0).max(1.0)))
    };
    // Loop k exists where at least 2k+2 lines fit across: T >= (2k+1.5)w,
    // that is, inside the island shrunk by d_nom + w/4.
    let d_nom = |k: usize| if k == 0 { wo * 0.5 } else { wo + (k as f64 - 0.5) * w };
    let mut insides: Vec<Shapes> = Vec::new();
    for k in 0..n {
        let a = geom::offset(island, -(d_nom(k) + 0.25 * w));
        if a.is_empty() {
            break;
        }
        insides.push(a);
    }
    let thin = near.is_some();
    let no_shapes: Shapes = Vec::new();
    let c = Ctx {
        wp,
        n,
        grid: EdgeGrid::new(island, (w * 2.0).max(0.5)),
        thick_t: 2.0 * thick_r,
        max_ray: 2.0 * thick_r + w,
        near,
        // Only read near thin sections; most islands have none.
        inside: if thin { insides.iter().map(|a| EdgeGrid::new(a, (w * 2.0).max(0.5))).collect() } else { Vec::new() },
        opened: EdgeGrid::new(if thin { &opened } else { &no_shapes }, (w * 2.0).max(0.5)),
    };

    let mut loops: Vec<Vec<ExtrusionPath>> = Vec::new();
    for (k, shrunk) in insides.iter().enumerate() {
        let d_nom = d_nom(k);
        let wk = if k == 0 { wo } else { w };
        let e = d_nom + 0.25 * w;
        let centre = geom::offset(shrunk, e - d_nom);
        if centre.is_empty() {
            break;
        }
        let mut ring = Vec::new();
        for shape in &centre {
            for (ci, contour) in shape.iter().enumerate() {
                let mut pts = geom::simplify_closed(contour, 0.01);
                if pts.len() < 3 {
                    continue;
                }
                if geom::signed_area(&pts) < 0.0 {
                    pts.reverse(); // print every loop counter-clockwise
                }
                let hole = ci > 0;
                let (pts, widths) = shape_loop(&c, pts, hole, k, d_nom, wk);
                if pts.len() < 3 {
                    continue;
                }
                let role = if k == 0 { Role::OuterWall } else { Role::InnerWall };
                let mut path = ExtrusionPath::new(role, pts, true, wk);
                path.widths = widths;
                path.initial = wp.initial;
                ring.push(path);
            }
        }
        loops.push(ring);
    }

    let (thin, centre) = if thin_zone.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        centre_lines(&c, island, &thin_zone, thick_r)
    };
    Walls { loops, thin, centre, inner }
}

/// Move and resize one loop's vertices to share the local thickness evenly.
fn shape_loop(c: &Ctx, pts: Vec<Point>, hole: bool, k: usize, d_nom: f64, wk: f64) -> (Vec<Point>, Option<Vec<f64>>) {
    let w = c.wp.w;
    let m = pts.len();
    // Is the loop thin anywhere? Check vertices and segment midpoints.
    let thin_at = |p: Point, t: Point| thickness(c, p, wall_side(t, hole)).is_some();
    let vthin: Vec<bool> = (0..m).map(|j| thin_at(pts[j], vertex_tangent(&pts, j))).collect();
    let sthin: Vec<bool> = (0..m)
        .map(|j| {
            let a = pts[j];
            let b = pts[(j + 1) % m];
            vthin[j] || vthin[(j + 1) % m] || thin_at([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5], unit([b[0] - a[0], b[1] - a[1]]))
        })
        .collect();
    if !sthin.iter().any(|t| *t) {
        return (pts, None);
    }

    // Resample thin segments so the width can change along them.
    let step = (w * 0.5).max(0.05);
    let mut rp: Vec<Point> = Vec::with_capacity(m * 2);
    for j in 0..m {
        let a = pts[j];
        let b = pts[(j + 1) % m];
        rp.push(a);
        if sthin[j] {
            let d = geom::dist(a, b);
            let cnt = (d / step).floor() as usize;
            for q in 1..cnt.max(1) {
                let t = q as f64 / cnt as f64;
                rp.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
    }
    let m = rp.len();
    let tangents: Vec<Point> = (0..m).map(|j| vertex_tangent(&rp, j)).collect();
    let mut shift = vec![0.0; m];
    let mut width = vec![wk; m];
    let lo = 2 * k + 2;
    let hi = 2 * c.n + 1;
    for j in 0..m {
        let u = wall_side(tangents[j], hole);
        if let Some((l0, t)) = thickness(c, rp[j], u) {
            let off = l0 - 0.5 * t;
            let nb = lines_at(c, [rp[j][0] + u[0] * off, rp[j][1] + u[1] * off], t, lo, hi);
            let b = (t / nb as f64).clamp(c.wp.min_w, c.wp.max_w);
            let d_new = (k as f64 + 0.5) * b;
            shift[j] = (l0 - d_new).clamp(-0.5 * w, 0.5 * w);
            width[j] = b;
        }
    }
    let _ = d_nom;
    // Smooth along the loop so neighbouring vertices agree.
    for _ in 0..2 {
        let (s0, w0) = (shift.clone(), width.clone());
        for j in 0..m {
            let (a, b) = ((j + m - 1) % m, (j + 1) % m);
            shift[j] = 0.25 * s0[a] + 0.5 * s0[j] + 0.25 * s0[b];
            width[j] = 0.25 * w0[a] + 0.5 * w0[j] + 0.25 * w0[b];
        }
    }
    let moved: Vec<Point> = (0..m)
        .map(|j| {
            let u = wall_side(tangents[j], hole);
            [rp[j][0] + u[0] * shift[j], rp[j][1] + u[1] * shift[j]]
        })
        .collect();

    // Drop points that neither shape the path nor change the width.
    let mut keep = vec![false; m];
    for i in geom::rdp_indices(&moved, 0.01) {
        keep[i] = true;
    }
    for j in 0..m {
        let (a, b) = ((j + m - 1) % m, (j + 1) % m);
        if (width[j] - width[a]).abs() > 0.012 || (width[j] - width[b]).abs() > 0.012 {
            keep[j] = true;
        }
    }
    let mut out_p = Vec::new();
    let mut out_w = Vec::new();
    for j in 0..m {
        if keep[j] {
            out_p.push(moved[j]);
            out_w.push(width[j]);
        }
    }
    let varies = out_w.iter().any(|x| (x - wk).abs() > 1e-3);
    (out_p, if varies { Some(out_w) } else { None })
}

/// Points at most `step` apart, widths interpolated in between.
fn resample(l: &MedialLine, step: f64) -> MedialLine {
    let mut points = Vec::new();
    let mut widths = Vec::new();
    for j in 0..l.points.len() {
        points.push(l.points[j]);
        widths.push(l.widths[j]);
        if j + 1 == l.points.len() {
            break;
        }
        let (a, b) = (l.points[j], l.points[j + 1]);
        let cnt = (geom::dist(a, b) / step).ceil() as usize;
        for q in 1..cnt {
            let t = q as f64 / cnt as f64;
            points.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            widths.push(l.widths[j] + (l.widths[j + 1] - l.widths[j]) * t);
        }
    }
    MedialLine { points, widths }
}

/// Centre lines where an odd number of lines fits across the wall.
fn centre_lines(
    c: &Ctx,
    island: &Shapes,
    thin_zone: &Shapes,
    thick_r: f64,
) -> (Vec<ExtrusionPath>, Vec<ExtrusionPath>) {
    let wp = c.wp;
    let w = wp.w;
    if !wp.thin_walls && !wp.gap_fill {
        return (Vec::new(), Vec::new());
    }
    // The medial axis only needs the surroundings of the thin parts. Where
    // the region is cut off, the axis bends towards the cut's corners for
    // about half the part's thickness, so cut a full thickness past the thin
    // part: the bent stretch then lies where infill takes over and is
    // dropped below.
    let region = geom::intersection(island, &geom::offset(thin_zone, 2.0 * thick_r + w));
    let sample = (w * 0.2).clamp(0.04, 0.1);
    let hi = 2 * c.n + 1;

    let mut singles: Vec<MedialLine> = Vec::new();
    let mut middles: Vec<MedialLine> = Vec::new();
    for line in medial::medial_axis(&region, sample) {
        let line = resample(&line, w * 0.25);
        let mut run_p: Vec<Point> = Vec::new();
        let mut run_w: Vec<f64> = Vec::new();
        let mut run_nb = 0usize;
        let mut flush = |p: &mut Vec<Point>, wd: &mut Vec<f64>, nb: usize| {
            // Short bursts of an extra line (around corners, where the
            // thickness only peaks briefly) would just overfill the loops.
            let long_enough = nb == 1 || geom::contour_length(p, false) >= 2.0 * w;
            if p.len() >= 2 && long_enough {
                let l = MedialLine { points: std::mem::take(p), widths: std::mem::take(wd) };
                if nb == 1 { singles.push(l) } else { middles.push(l) }
            }
            p.clear();
            wd.clear();
        };
        let np = line.points.len();
        for (j, (q, &t_med)) in line.points.iter().zip(&line.widths).enumerate() {
            // Measure the thickness the way the loops do (rays straight
            // across), so both sides count the same number of lines where
            // it is close to a half; the medial axis width is a sampled
            // estimate. Where the two disagree (forks, ends) keep the latter.
            let tan = unit([
                line.points[(j + 1).min(np - 1)][0] - line.points[j.saturating_sub(1)][0],
                line.points[(j + 1).min(np - 1)][1] - line.points[j.saturating_sub(1)][1],
            ]);
            let nrm = [-tan[1], tan[0]];
            let t = match (c.grid.ray_hit(*q, nrm, c.max_ray), c.grid.ray_hit(*q, [-nrm[0], -nrm[1]], c.max_ray)) {
                (Some(a), Some(b)) if (a + b - t_med).abs() < 0.1 * t_med => a + b,
                _ => t_med,
            };
            // Infill takes over only where it's thick enough *and* inside the
            // opened region, the same test the loops use: the opened region
            // alone reaches too far at sharp tips (its offset bevels them).
            let infill = t >= c.thick_t && c.opened.contains(*q);
            let nb = if infill { 0 } else { lines_at(c, *q, t, 1, hi) };
            // How fast the thickness changes along the axis. Walls that are
            // nearly parallel change slowly; corners change fast, and an
            // extra line there would only pile up plastic.
            let (a, b) = (j.saturating_sub(2), (j + 2).min(np - 1));
            let ds = geom::dist(line.points[a], line.points[b]);
            let slope = if ds > 1e-9 { (line.widths[b] - line.widths[a]).abs() / ds } else { 0.0 };
            let parallel = slope < MAX_SLOPE;
            let wanted = nb % 2 == 1 && if nb == 1 { wp.thin_walls } else { wp.gap_fill && parallel };
            let nb = if wanted { nb } else { 0 };
            if nb != run_nb && !run_p.is_empty() {
                flush(&mut run_p, &mut run_w, run_nb);
            }
            run_nb = nb;
            if nb > 0 {
                run_p.push(*q);
                run_w.push(t / nb as f64);
            }
        }
        flush(&mut run_p, &mut run_w, run_nb);
    }
    let to_paths = |lines: Vec<MedialLine>, role: Role| -> Vec<ExtrusionPath> {
        medial::printable(lines, wp.min_w, wp.max_w, w)
            .into_iter()
            .map(|l| {
                let mut e = ExtrusionPath::variable(role, l.points, l.widths);
                e.initial = wp.initial;
                e
            })
            .collect()
    };
    (to_paths(singles, Role::OuterWall), to_paths(middles, Role::InnerWall))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Shapes {
        vec![vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]]
    }

    fn params() -> WallParams {
        WallParams { count: 3, w: 0.45, wo: 0.45, min_w: 0.2, max_w: 0.72, thin_walls: true, gap_fill: true, initial: false }
    }

    /// Extruded area (length x width) of every path.
    fn covered(walls: &Walls) -> f64 {
        let mut a = 0.0;
        let all = walls.loops.iter().flatten().chain(&walls.thin).chain(&walls.centre);
        for p in all {
            let n = p.points.len();
            let segs = if p.closed { n } else { n - 1 };
            for j in 0..segs {
                a += geom::dist(p.points[j], p.points[(j + 1) % n]) * p.segment_width(j);
            }
        }
        a
    }

    #[test]
    fn thick_parts_keep_nominal_walls() {
        let walls = variable_walls(&rect(0.0, 0.0, 20.0, 20.0), &params());
        assert_eq!(walls.loops.len(), 3);
        for ring in &walls.loops {
            assert_eq!(ring.len(), 1);
            assert!(ring[0].widths.is_none(), "square walls should keep their width");
        }
        assert!(walls.thin.is_empty() && walls.centre.is_empty());
        let a = geom::shapes_area(&walls.inner);
        let side = 20.0 - 2.0 * 3.0 * 0.45;
        assert!((a - side * side).abs() < 0.5, "infill area {a}");
    }

    /// Every thickness from half a line to almost eight lines is filled,
    /// including the exact thicknesses where one more loop starts to fit or
    /// infill takes over (those once got nothing down the middle).
    #[test]
    fn strips_of_every_thickness_are_filled() {
        for count in [2usize, 3, 4] {
            let wp = WallParams { count, ..params() };
            for k in 0..=150 {
                let t = 0.5 + k as f64 * 0.02;
                let t = if k % 10 == 5 { (t / 0.225).round() * 0.225 } else { t }; // the exact (2k+1.5)w points too
                let walls = variable_walls(&rect(0.0, 0.0, 20.0, t), &wp);
                let cov = (covered(&walls) + geom::shapes_area(&walls.inner)) / (20.0 * t);
                assert!((cov - 1.0).abs() < 0.1, "{count} walls, {t:.3} mm strip: {:.0}% filled", cov * 100.0);
            }
            for t in [0.675, 1.575, 2.475, 3.375] {
                let walls = variable_walls(&rect(0.0, 0.0, 20.0, t), &wp);
                let cov = (covered(&walls) + geom::shapes_area(&walls.inner)) / (20.0 * t);
                assert!((cov - 1.0).abs() < 0.1, "{count} walls, {t:.3} mm strip: {:.0}% filled", cov * 100.0);
            }
        }
    }

    /// Every line drawn at its width, as polygons.
    fn drawn(walls: &Walls) -> Shapes {
        let mut quads: Vec<Vec<Point>> = Vec::new();
        for p in walls.loops.iter().flatten().chain(&walls.thin).chain(&walls.centre) {
            let n = p.points.len();
            let segs = if p.closed { n } else { n - 1 };
            for j in 0..segs {
                let (a, b) = (p.points[j], p.points[(j + 1) % n]);
                let d = geom::dist(a, b);
                if d < 1e-9 {
                    continue;
                }
                let r = p.segment_width(j) * 0.5;
                let (nx, ny) = (-(b[1] - a[1]) / d * r, (b[0] - a[0]) / d * r);
                quads.push(vec![[a[0] - nx, a[1] - ny], [b[0] - nx, b[1] - ny], [b[0] + nx, b[1] + ny], [a[0] + nx, a[1] + ny]]);
                quads.push((0..12).map(|k| {
                    let t = k as f64 / 12.0 * std::f64::consts::TAU;
                    [b[0] + r * t.cos(), b[1] + r * t.sin()]
                }).collect());
            }
        }
        geom::from_contours(&quads, i_overlay::core::fill_rule::FillRule::NonZero)
    }

    /// A fin tapering from 0.3 to 3.6 mm passes through every thickness:
    /// no stretch of it may be left without plastic.
    #[test]
    fn tapered_fins_have_no_holes() {
        for count in [1usize, 2, 3, 4] {
            let fin: Shapes = vec![vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 3.6], [0.0, 0.3]]]];
            let walls = variable_walls(&fin, &WallParams { count, ..params() });
            let lines = geom::union(&drawn(&walls), &walls.inner);
            let holes = geom::opening(&geom::difference(&fin, &lines), 0.05);
            for h in &holes {
                let a = geom::shapes_area(&vec![h.clone()]);
                let b = geom::bbox(&vec![h.clone()]);
                assert!(a < 0.15, "{count} walls: {a:.2} mm² unfilled at x {:.1}..{:.1}", b.min[0], b.max[0]);
            }
        }
    }

    /// A layer through the bottom of a domed vase: a 4.7 × 0.3 mm sliver of a
    /// hole with needle-sharp ends. Mitred offsets once grew those ends into
    /// spikes ~3× the offset long, which carved the infill region away on
    /// both sides of the hole and left 9 mm² empty.
    #[test]
    fn sliver_hole_tips_leave_no_gaps() {
        let outline = [
            [89.3934, 1.1868], [88.6328, 0.0], [111.3672, 0.0], [110.6066, 1.1868], [109.5159, 2.58482], [108.33355, 3.82493],
            [107.07095, 4.89517], [105.74025, 5.78524], [104.35427, 6.48657], [102.92635, 6.99239], [101.6571, 7.25866],
            [101.47026, 7.29785], [100.0, 7.4], [98.52974, 7.29785], [97.07365, 6.99239], [95.64573, 6.48657], [94.25975, 5.78524],
            [92.92905, 4.89517], [91.66645, 3.82493], [90.4841, 2.58482],
        ];
        let hole = [[97.65932, 2.82843], [98.82379, 3.07564], [100.0, 3.15736], [101.17621, 3.07564], [102.34912, 2.82843]];
        let island: Shapes = vec![vec![outline.to_vec(), hole.to_vec()]];
        let walls = variable_walls(&island, &WallParams { count: 3, w: 0.45, wo: 0.42, ..params() });
        let lines = geom::union(&drawn(&walls), &walls.inner);
        let empty = geom::shapes_area(&geom::opening(&geom::difference(&island, &lines), 0.05));
        assert!(empty < 1.5, "{empty:.2} mm² left empty around the sliver hole (was 9.3)");
    }

    #[test]
    fn strips_are_filled_evenly() {
        // Strips of many thicknesses: the lines should cover each one with
        // neither gaps nor piles of plastic.
        for t in [0.5, 0.8, 1.0, 1.3, 1.6, 2.0, 2.4, 2.9] {
            let len = 30.0;
            let walls = variable_walls(&rect(0.0, 0.0, len, t), &params());
            assert!(geom::shapes_area(&walls.inner) < 1e-6, "{t} mm strip should have no infill");
            let a = covered(&walls);
            let area = len * t;
            assert!((a / area - 1.0).abs() < 0.1, "{t} mm strip: covered {a:.2} of {area:.2}");
            // every line stays within the allowed widths
            for p in walls.loops.iter().flatten().chain(&walls.thin).chain(&walls.centre) {
                let n = p.points.len();
                for j in 0..n.saturating_sub(1) {
                    let sw = p.segment_width(j);
                    assert!((0.19..=0.73).contains(&sw), "{t} mm strip: width {sw}");
                }
            }
        }
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;



    /// Prints coverage numbers and draws every line at its real width.
    /// `WALLS_SVG=/path/walls.svg cargo test -p cr30-core walls_picture -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn walls_picture() {
        let wp = WallParams { count: 3, w: 0.45, wo: 0.45, min_w: 0.2, max_w: 0.72, thin_walls: true, gap_fill: true, initial: false };
        let cov = |walls: &Walls| -> f64 {
            let mut a = 0.0;
            for p in walls.loops.iter().flatten().chain(&walls.thin).chain(&walls.centre) {
                let n = p.points.len();
                let segs = if p.closed { n } else { n - 1 };
                for j in 0..segs { a += geom::dist(p.points[j], p.points[(j + 1) % n]) * p.segment_width(j); }
            }
            a
        };
        for t in [0.3, 0.5, 0.7, 0.8, 1.0, 1.1, 1.3, 1.6, 1.8, 2.0, 2.2, 2.4, 2.6, 2.9, 3.2, 3.5, 4.0] {
            let sh = vec![vec![vec![[0.0, 0.0], [30.0, 0.0], [30.0, t], [0.0, t]]]];
            let wl = variable_walls(&sh, &wp);
            let ws: Vec<String> = wl.loops.iter().map(|r| r.iter().map(|p| format!("{:.3}", p.widths.as_ref().map(|v| v[v.len()/2]).unwrap_or(p.width))).collect::<Vec<_>>().join(",")).collect();
            println!("T={t:.1}: cover {:.3} loops [{}] thin {} centre {} (w {:?}) infill {:.2}", cov(&wl) / (30.0 * t), ws.join(" | "), wl.thin.len(), wl.centre.len(),
                wl.centre.first().or(wl.thin.first()).map(|p| p.widths.as_ref().unwrap()[p.widths.as_ref().unwrap().len()/2]), geom::shapes_area(&wl.inner));
        }
        // wedge 0 -> 4mm over 40mm
        let sh = vec![vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 4.0]]]];
        let wl = variable_walls(&sh, &wp);
        let area = geom::shapes_area(&sh) - geom::shapes_area(&wl.inner);
        println!("wedge: cover {:.3}, thin {} centre {}", cov(&wl) / area, wl.thin.len(), wl.centre.len());
        // ring: 20mm square with hole leaving 1.2mm walls
        let sh = vec![vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]], vec![[1.2, 1.2], [1.2, 18.8], [18.8, 18.8], [18.8, 1.2]]]];
        let wl = variable_walls(&sh, &wp);
        println!("ring: cover {:.3}, loops {:?}, thin {} centre {}", cov(&wl) / geom::shapes_area(&sh), wl.loops.iter().map(|r| r.len()).collect::<Vec<_>>(), wl.thin.len(), wl.centre.len());
        let sh = vec![vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]], vec![[2.0, 2.0], [2.0, 18.0], [18.0, 18.0], [18.0, 2.0]]]];
        let wl = variable_walls(&sh, &wp);
        // SVG of a few shapes with every line at its real width
        let shapes: Vec<Shapes> = vec![
            vec![vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 4.0]]]],
            vec![vec![vec![[0.0, 6.0], [40.0, 6.0], [40.0, 9.0], [20.0, 7.6], [0.0, 9.5]]]],
            vec![vec![vec![[0.0, 12.0], [14.0, 12.0], [14.0, 26.0], [0.0, 26.0]], vec![[2.0, 13.5], [2.0, 24.5], [12.5, 24.5], [12.5, 13.5]]]],
            vec![vec![vec![[18.0, 12.0], [40.0, 12.0], [40.0, 14.5], [21.0, 14.5], [21.0, 26.0], [18.0, 26.0]]]],
            vec![vec![(0..64).map(|i| { let a = i as f64 / 64.0 * std::f64::consts::TAU; let r = if i % 2 == 0 { 6.0 } else { 6.0 }; [30.0 + r * a.cos(), 34.0 + r * a.sin()] }).collect(),
                      (0..64).rev().map(|i| { let a = i as f64 / 64.0 * std::f64::consts::TAU; [31.2 + 4.0 * a.cos(), 34.0 + 4.0 * a.sin()] }).collect()]],
            vec![vec![vec![[0.0, 30.0], [16.0, 30.0], [8.0, 42.0]]]],
        ];
        let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg' viewBox='-1 -1 44 46' width='1320' height='1380' style='background:#fff'><g transform='translate(0,44) scale(1,-1)'>");
        for sh in &shapes {
            for c in sh.iter().flatten() {
                svg += "<polygon fill='#eee' stroke='#000' stroke-width='0.02' points='";
                for q in c { svg += &format!("{:.3},{:.3} ", q[0], q[1]); }
                svg += "'/>";
            }
            let wl = variable_walls(sh, &wp);
            let mut draw = |p: &ExtrusionPath, col: &str| {
                let n = p.points.len();
                let segs = if p.closed { n } else { n - 1 };
                for j in 0..segs {
                    let (a, b) = (p.points[j], p.points[(j + 1) % n]);
                    svg += &format!("<line x1='{:.3}' y1='{:.3}' x2='{:.3}' y2='{:.3}' stroke='{col}' stroke-opacity='0.55' stroke-linecap='round' stroke-width='{:.3}'/>", a[0], a[1], b[0], b[1], p.segment_width(j));
                }
            };
            let cols = ["#d33", "#36c", "#2a2"];
            for (k, ring) in wl.loops.iter().enumerate() { for p in ring { draw(p, cols[k % 3]); } }
            for p in &wl.thin { draw(p, "#f80"); }
            for p in &wl.centre { draw(p, "#a3c"); }
            for c in wl.inner.iter().flatten() {
                svg += "<polygon fill='none' stroke='#999' stroke-dasharray='0.2 0.2' stroke-width='0.05' points='";
                for q in c { svg += &format!("{:.3},{:.3} ", q[0], q[1]); }
                svg += "'/>";
            }
        }
        svg += "</g></svg>";
        std::fs::write(std::env::var("WALLS_SVG").unwrap_or("/tmp/walls.svg".into()), svg).unwrap();
        println!("ring2: cover {:.3}, loops {:?}, thin {} centre {}", cov(&wl) / geom::shapes_area(&sh), wl.loops.iter().map(|r| r.len()).collect::<Vec<_>>(), wl.thin.len(), wl.centre.len());
    }
}
