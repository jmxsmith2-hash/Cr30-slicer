//! Belt printer kinematics for the Creality CR-30.
//!
//! The CR-30 nozzle moves across the belt (X) and up a gantry tilted at
//! `θ` (45°) to the belt surface (Y). The belt itself is the Z axis, and it
//! never ends. Every layer is a plane that contains the X axis and the gantry
//! direction, so layers are tilted at θ to the belt.
//!
//! We map world coordinates (x across, y along the belt, z up from the belt)
//! to machine coordinates (X, Y, Z):
//!
//! ```text
//!   X = x
//!   Y = z / sin θ            distance travelled up the gantry
//!   Z = y + z · cot θ        belt position at which this point is printed
//! ```
//!
//! This is a shear. In machine space every layer is a plane `Z = const`, so a
//! normal planar slicer works unchanged, and the 2D coordinates of each slice
//! are directly the X/Y the printer moves to. In-plane distances are true
//! distances because X and the gantry direction are orthonormal.
//!
//! Two layers `ΔZ` apart along the belt are `ΔZ · sin θ` apart perpendicular
//! to the layer planes; that perpendicular thickness is the real layer height.

#[derive(Clone, Copy, Debug)]
pub struct BeltTransform {
    pub sin: f64,
    pub cos: f64,
}

impl BeltTransform {
    pub fn new(gantry_angle_deg: f64) -> Self {
        let a = gantry_angle_deg.clamp(10.0, 80.0).to_radians();
        BeltTransform { sin: a.sin(), cos: a.cos() }
    }

    #[inline]
    pub fn world_to_machine(&self, p: [f64; 3]) -> [f64; 3] {
        [p[0], p[2] / self.sin, p[1] + p[2] * self.cos / self.sin]
    }

    #[inline]
    pub fn machine_to_world(&self, m: [f64; 3]) -> [f64; 3] {
        let z = m[1] * self.sin;
        [m[0], m[2] - m[1] * self.cos, z]
    }

    /// Belt advance between layers for a perpendicular layer height `h`.
    pub fn belt_step(&self, h: f64) -> f64 {
        h / self.sin
    }

    /// In-plane Y offset (machine) between a point in layer i and the point
    /// in layer i-1 lying on the same layer normal.
    pub fn normal_shift(&self, h: f64) -> f64 {
        h * self.cos / self.sin
    }

    /// Y shift per layer of a world-vertical line (used for supports that
    /// drop straight down onto the belt).
    pub fn vertical_shift(&self, h: f64) -> f64 {
        self.belt_step(h) / self.cos
    }

    /// [`normal_shift`](Self::normal_shift) for two layers `dz` apart on the belt.
    pub fn normal_shift_dz(&self, dz: f64) -> f64 {
        dz * self.cos
    }

    /// [`vertical_shift`](Self::vertical_shift) for two layers `dz` apart on the belt.
    pub fn vertical_shift_dz(&self, dz: f64) -> f64 {
        dz / self.cos
    }

    /// Layer normal in world coordinates (unit vector, x/y/z).
    pub fn layer_normal(&self) -> [f64; 3] {
        [0.0, self.sin, self.cos]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let t = BeltTransform::new(45.0);
        let p = [12.0, 34.0, 56.0];
        let m = t.world_to_machine(p);
        let q = t.machine_to_world(m);
        for k in 0..3 {
            assert!((p[k] - q[k]).abs() < 1e-9);
        }
    }

    #[test]
    fn layer_spacing() {
        // Two points on a layer normal, perpendicular distance h, must differ
        // in Z by the belt step.
        let t = BeltTransform::new(45.0);
        let h = 0.2;
        let n = [0.0, t.sin, t.cos]; // layer normal in world (y, z)
        let a = [0.0, 10.0, 5.0];
        let b = [0.0, a[1] + n[1] * h, a[2] + n[2] * h];
        let ma = t.world_to_machine(a);
        let mb = t.world_to_machine(b);
        assert!(((mb[2] - ma[2]) - t.belt_step(h)).abs() < 1e-9);
        // and its in-plane shift matches normal_shift
        assert!(((mb[1] - ma[1]) - t.normal_shift(h)).abs() < 1e-9);
    }

    #[test]
    fn vertical_line_shift() {
        let t = BeltTransform::new(45.0);
        let h = 0.2;
        let a = t.world_to_machine([0.0, 10.0, 5.0]);
        let b = t.world_to_machine([0.0, 10.0, 5.0 - t.belt_step(h) * t.sin / t.cos]);
        assert!(((a[2] - b[2]) - t.belt_step(h)).abs() < 1e-9);
        assert!(((a[1] - b[1]) - t.vertical_shift(h)).abs() < 1e-9);
    }
}
