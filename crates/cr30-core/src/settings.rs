//! All slicer settings. Grouped into printer, material and process profiles,
//! each serialisable to TOML so they can be saved and shared.

use crate::config::{self, names, record};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    Klipper,
    Marlin,
}
names!(Firmware { Klipper, Marlin });

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InfillPattern {
    Rectilinear,
    Grid,
    Gyroid,
    Honeycomb,
    /// Three line sets forming tilted cubes: strong in every direction.
    Cubic,
    /// Cubic, getting sparser deep inside the part, away from walls and tops.
    AdaptiveCubic,
    /// Branches that only hold up top surfaces: least plastic, fastest.
    Lightning,
}
names!(InfillPattern { Rectilinear, Grid, Gyroid, Honeycomb, Cubic, AdaptiveCubic, Lightning });

impl InfillPattern {
    pub fn all() -> [InfillPattern; 7] {
        [
            InfillPattern::Gyroid,
            InfillPattern::Grid,
            InfillPattern::Rectilinear,
            InfillPattern::Honeycomb,
            InfillPattern::Cubic,
            InfillPattern::AdaptiveCubic,
            InfillPattern::Lightning,
        ]
    }
    pub fn label(&self) -> &'static str {
        match self {
            InfillPattern::Rectilinear => "Rectilinear",
            InfillPattern::Grid => "Grid",
            InfillPattern::Gyroid => "Gyroid",
            InfillPattern::Honeycomb => "Honeycomb",
            InfillPattern::Cubic => "Cubic",
            InfillPattern::AdaptiveCubic => "Adaptive cubic",
            InfillPattern::Lightning => "Lightning",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrimType {
    None,
    /// A flat ring on the belt around the part's footprint.
    Outer,
    /// Round pads on the footprint's corners only (easy to remove).
    MouseEars,
}
names!(BrimType { None, Outer, MouseEars });

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeamMode {
    /// Line seams up on one side, preferring hidden concave corners.
    Aligned,
    /// Start each loop at the point nearest the nozzle (fastest).
    Nearest,
    /// Scatter seams to avoid a visible line.
    Random,
}
names!(SeamMode { Aligned, Nearest, Random });

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportStyle {
    /// Columns that fill the whole area under an overhang (sturdy, easy).
    Grid,
    /// Branches that merge on the way down to the belt (less material,
    /// smaller scars, easy to remove from curved parts).
    Tree,
}
names!(SupportStyle { Grid, Tree });

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallOrder {
    InnerOuter,
    OuterInner,
    /// Inner, then outer, then remaining inner walls: best surface + accuracy.
    InnerOuterInner,
}
names!(WallOrder { InnerOuter, OuterInner, InnerOuterInner });

#[derive(Clone, Debug)]
pub struct PrinterSettings {
    pub name: String,
    pub firmware: Firmware,
    /// Usable width across the belt (machine X), mm.
    pub bed_width: f64,
    /// Max travel along the 45° gantry (machine Y), mm.
    pub gantry_travel: f64,
    /// Angle between the gantry and the belt surface, degrees. CR-30: 45.
    pub gantry_angle: f64,
    /// +1 when the belt advances towards +Z as parts move away from the nozzle.
    pub belt_direction: f64,
    /// Multiplier for belt (Z) moves, for firmware that scales belt steps.
    pub belt_scale: f64,
    pub nozzle_diameter: f64,
    pub filament_diameter: f64,
    pub max_accel: f64,
    pub max_speed: f64,
    pub travel_speed: f64,
    pub travel_accel: f64,
    /// Klipper square_corner_velocity / Marlin jerk equivalent, mm/s.
    pub square_corner_velocity: f64,
    /// The extruder motor sits on the frame and pushes filament through a
    /// PTFE tube (the stock CR-30). Bowden needs longer retractions and much
    /// more pressure advance than a direct drive.
    pub bowden: bool,
    /// Belt levelling: `[x, y]` points across the belt, where `y` is the
    /// gantry height (machine Y) at which the nozzle just touches the belt
    /// at that `x` (measure a gap with feeler gauges and subtract it). Every move is raised to follow them (see `level`).
    /// Empty: the belt is taken to be at Y = 0 everywhere.
    pub belt_level: Vec<[f64; 2]>,
    pub retract_length: f64,
    pub retract_speed: f64,
    pub deretract_extra: f64,
    pub retract_min_travel: f64,
    pub wipe_distance: f64,
    /// Replace runs of short segments on curves with G2/G3 arcs. Klipper
    /// needs `[gcode_arcs]` in printer.cfg; Creality Marlin usually has it.
    pub arc_fitting: bool,
    /// Max distance between the arc and the original path, mm.
    pub arc_tolerance: f64,
    pub start_gcode: String,
    pub end_gcode: String,
    /// Sonic Pad / Moonraker address, e.g. 192.168.1.50 (port 7125 default).
    pub moonraker_host: String,
}
record!(PrinterSettings {
    name, firmware, bed_width, gantry_travel, gantry_angle, belt_direction, belt_scale, nozzle_diameter, filament_diameter, max_accel, max_speed, travel_speed, travel_accel, square_corner_velocity, bowden, belt_level, retract_length, retract_speed, deretract_extra, retract_min_travel, wipe_distance, arc_fitting, arc_tolerance, start_gcode, end_gcode, moonraker_host,
});

impl Default for PrinterSettings {
    fn default() -> Self {
        PrinterSettings {
            name: "Creality CR-30 (Sonic Pad / Klipper)".into(),
            firmware: Firmware::Klipper,
            bed_width: 200.0,
            gantry_travel: 240.0,
            gantry_angle: 45.0,
            belt_direction: 1.0,
            belt_scale: 1.0,
            nozzle_diameter: 0.4,
            filament_diameter: 1.75,
            max_accel: 3000.0,
            max_speed: 150.0, // the firmware allows 300, but a stock CR-30 grinds and skips above ~150
            travel_speed: 150.0, // a stock CR-30 grinds and skips at 250
            travel_accel: 3000.0,
            square_corner_velocity: 5.0,
            bowden: true,
            belt_level: Vec::new(),
            retract_length: Self::default_retraction(true).0,
            retract_speed: Self::default_retraction(true).1,
            deretract_extra: 0.0,
            retract_min_travel: 1.5,
            wipe_distance: 1.0,
            arc_fitting: false,
            arc_tolerance: 0.02,
            start_gcode: DEFAULT_START_KLIPPER.into(),
            end_gcode: DEFAULT_END.into(),
            moonraker_host: String::new(),
        }
    }
}

impl PrinterSettings {
    /// Starting retraction (length mm, speed mm/s) for the extruder type,
    /// before the retraction calibration print.
    pub fn default_retraction(bowden: bool) -> (f64, f64) {
        if bowden { (5.0, 40.0) } else { (0.8, 40.0) }
    }
}

pub const DEFAULT_START_KLIPPER: &str = "\
; --- CR-30 start (Klipper) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28                  ; homes X and the gantry; the belt (Z) is set to 0 by
                     ; [homing_override] set_position_z: 0 in printer.cfg (see README)
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
; purge line on the belt, across X, close to the belt surface
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Y2 F3000          ; lift off the purge line
G1 Z{purge_advance} F300 ; advance belt past the purge line (belt max 5 mm/s)
G92 Z0
";

pub const DEFAULT_START_MARLIN: &str = "\
; --- CR-30 start (Marlin) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28 X Y              ; home X and the gantry only: the belt has no end
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Y2 F3000
G1 Z{purge_advance} F300
G92 Z0
";

pub const DEFAULT_END: &str = "\
; --- end ---
M104 S0
M140 S0
M107
G90
G1 Y{park_y} F3000   ; lift the gantry away from the part
G91
G1 Z{roll_out} F300  ; roll the finished part forward
G90
M84
";

/// Start and end G-code that earlier versions stored in saved settings:
/// replaced with the current defaults when settings are loaded.
const OLD_DEFAULTS: &[&str] = &[
    r#"; --- CR-30 start (Klipper) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28                  ; homes X and the gantry; the belt (Z) is set to 0 by
                     ; [homing_override] set_position_z: 0 in printer.cfg (see README)
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
; purge line on the belt, across X, close to the belt surface
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Y2 F3000          ; lift off the purge line
G1 Z3 F300           ; advance belt past the purge line (belt max 5 mm/s)
G92 Z0
"#,
    r#"; --- CR-30 start (Marlin) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28 X Y              ; home X and the gantry only: the belt has no end
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Y2 F3000
G1 Z3 F300
G92 Z0
"#,
    r#"; --- end ---
M104 S0
M140 S0
M107
G90
G1 Y{park_y} F3000   ; lift the gantry away from the part
G91
G1 Z20 F300          ; roll the finished part forward
G90
M84
"#,
    r#"; --- CR-30 start (Klipper) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28                  ; homes X and the gantry; the belt (Z) is set to 0 by
                     ; [homing_override] set_position_z: 0 in printer.cfg (see README)
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
; purge line on the belt, across X, close to the belt surface
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Z3 F600           ; advance belt past the purge line
G92 Z0
"#,
    r#"; --- CR-30 start (Marlin) ---
M140 S{bed_temp}
M104 S{first_layer_nozzle_temp}
G28
G92 Z0
M190 S{bed_temp}
M109 S{first_layer_nozzle_temp}
G90
M83
G92 E0
G1 X5 Y0.3 F6000
G1 X{purge_end_x} Y0.3 E12 F1200
G1 Z3 F600
G92 Z0
"#,
    r#"; --- end ---
M104 S0
M140 S0
M106 S0
G91
G1 Y10 F3000         ; lift gantry away from the part
G1 Z20 F1200         ; roll the finished part forward
G90
M84 X Y E
"#,
];

#[derive(Clone, Debug)]
pub struct MaterialSettings {
    pub name: String,
    /// PLA, PETG, TPU, ABS, ASA... written to the G-code header.
    pub filament_type: String,
    pub nozzle_temp: f64,
    pub first_layer_nozzle_temp: f64,
    pub bed_temp: f64,
    /// Max volumetric flow the hotend can melt, mm³/s.
    pub max_volumetric_flow: f64,
    pub flow_ratio: f64,
    pub density: f64,
    pub cost_per_kg: f64,
    /// Klipper pressure advance (emitted with SET_PRESSURE_ADVANCE), 0 = leave.
    pub pressure_advance: f64,
    pub fan_min: f64,
    pub fan_max: f64,
    pub fan_off_first_layers: u32,
    /// Slow down when a layer would be faster than this, seconds.
    pub min_layer_time: f64,
    pub min_print_speed: f64,
    /// Fan while printing bridges and steep overhangs, %.
    pub bridge_fan: f64,
    /// Material-specific retraction; `None` uses the printer's value.
    pub retract_length: Option<f64>,
    pub retract_speed: Option<f64>,
    /// Fan while printing walls that overhang the layer below, %.
    pub overhang_fan: f64,
    /// Fan while printing support interfaces, % (more fan = easier removal).
    pub support_interface_fan: f64,
    /// Layers faster than this get more fan, ramping from fan_min up to
    /// fan_max at min_layer_time, seconds.
    pub full_fan_layer_time: f64,
}
record!(MaterialSettings {
    name, filament_type, nozzle_temp, first_layer_nozzle_temp, bed_temp, max_volumetric_flow, flow_ratio, density, cost_per_kg, pressure_advance, fan_min, fan_max, fan_off_first_layers, min_layer_time, min_print_speed, bridge_fan, retract_length, retract_speed, overhang_fan, support_interface_fan, full_fan_layer_time,
});

impl Default for MaterialSettings {
    fn default() -> Self {
        MaterialSettings {
            name: "Generic PLA".into(),
            filament_type: "PLA".into(),
            // A few degrees hotter than brass defaults: a hardened/steel nozzle
            // transfers heat less well.
            nozzle_temp: 215.0,
            first_layer_nozzle_temp: 220.0,
            bed_temp: 60.0,
            // Stock CR-30 hotend with a non-brass nozzle: conservative.
            max_volumetric_flow: 11.0,
            flow_ratio: 0.98,
            density: 1.24,
            cost_per_kg: 20.0,
            pressure_advance: 0.045,
            fan_min: 80.0,
            fan_max: 100.0,
            fan_off_first_layers: 1,
            min_layer_time: 6.0,
            min_print_speed: 15.0,
            bridge_fan: 100.0,
            retract_length: None,
            retract_speed: None,
            overhang_fan: 100.0,
            support_interface_fan: 100.0,
            full_fan_layer_time: 30.0,
        }
    }
}

impl MaterialSettings {
    pub fn pla() -> Self {
        Self::default()
    }

    pub fn silk_pla() -> Self {
        MaterialSettings {
            name: "Silk PLA".into(),
            nozzle_temp: 222.0,
            first_layer_nozzle_temp: 225.0,
            // Silk melts more slowly and loses its shine when pushed hard.
            max_volumetric_flow: 8.0,
            pressure_advance: 0.05,
            ..Self::default()
        }
    }

    pub fn petg() -> Self {
        MaterialSettings {
            name: "Generic PETG".into(),
            filament_type: "PETG".into(),
            nozzle_temp: 240.0,
            first_layer_nozzle_temp: 245.0,
            bed_temp: 75.0,
            max_volumetric_flow: 9.0,
            flow_ratio: 0.96,
            density: 1.27,
            cost_per_kg: 22.0,
            pressure_advance: 0.07,
            fan_min: 30.0,
            fan_max: 60.0,
            fan_off_first_layers: 3,
            min_layer_time: 8.0,
            min_print_speed: 15.0,
            bridge_fan: 70.0,
            retract_length: Some(1.0),
            retract_speed: Some(35.0),
            overhang_fan: 80.0,
            support_interface_fan: 60.0,
            full_fan_layer_time: 20.0,
        }
    }

    pub fn tpu() -> Self {
        MaterialSettings {
            name: "Generic TPU 95A".into(),
            filament_type: "TPU".into(),
            nozzle_temp: 225.0,
            first_layer_nozzle_temp: 225.0,
            bed_temp: 45.0,
            // Flexible filament buckles if pushed fast.
            max_volumetric_flow: 3.5,
            flow_ratio: 1.0,
            density: 1.21,
            cost_per_kg: 30.0,
            pressure_advance: 0.0,
            fan_min: 50.0,
            fan_max: 80.0,
            fan_off_first_layers: 1,
            min_layer_time: 10.0,
            min_print_speed: 10.0,
            bridge_fan: 100.0,
            retract_length: Some(0.4),
            retract_speed: Some(20.0),
            overhang_fan: 100.0,
            support_interface_fan: 80.0,
            full_fan_layer_time: 30.0,
        }
    }

    pub fn abs() -> Self {
        MaterialSettings {
            name: "Generic ABS".into(),
            filament_type: "ABS".into(),
            nozzle_temp: 250.0,
            first_layer_nozzle_temp: 250.0,
            bed_temp: 100.0,
            max_volumetric_flow: 10.0,
            flow_ratio: 0.95,
            density: 1.04,
            cost_per_kg: 20.0,
            pressure_advance: 0.05,
            fan_min: 0.0,
            fan_max: 20.0,
            fan_off_first_layers: 3,
            min_layer_time: 8.0,
            min_print_speed: 15.0,
            bridge_fan: 40.0,
            retract_length: Some(0.8),
            retract_speed: Some(40.0),
            overhang_fan: 40.0,
            support_interface_fan: 30.0,
            full_fan_layer_time: 15.0,
        }
    }

    pub fn asa() -> Self {
        MaterialSettings {
            name: "Generic ASA".into(),
            filament_type: "ASA".into(),
            // The stock CR-30 hotend tops out at 250 °C (Klipper max_temp).
            nozzle_temp: 250.0,
            first_layer_nozzle_temp: 250.0,
            density: 1.07,
            cost_per_kg: 25.0,
            fan_max: 25.0,
            ..Self::abs()
        }
    }

    pub fn presets() -> Vec<MaterialSettings> {
        vec![Self::pla(), Self::silk_pla(), Self::petg(), Self::tpu(), Self::abs(), Self::asa()]
    }

    /// The presets with pressure advance and retraction suited to the
    /// extruder type. The plain presets are direct-drive values.
    pub fn presets_for(bowden: bool) -> Vec<MaterialSettings> {
        Self::presets().into_iter().map(|m| m.for_extruder(bowden)).collect()
    }

    /// Starting pressure advance and retraction for a Bowden extruder: the
    /// tube adds a lot of springiness between the motor and the nozzle.
    /// Direct drive keeps the preset's own values. Run the pressure advance
    /// and retraction calibration prints to fine-tune either.
    pub fn for_extruder(mut self, bowden: bool) -> Self {
        if !bowden {
            return self;
        }
        let kind = self.filament_type.to_ascii_uppercase();
        let silk = self.name.to_ascii_lowercase().contains("silk");
        self.pressure_advance = match kind.as_str() {
            "PETG" => 0.6,
            "TPU" => 0.0,
            _ if silk => 0.55,
            _ => 0.5,
        };
        if self.retract_length.is_some() {
            let (len, speed) = match kind.as_str() {
                "PETG" => (5.5, 35.0),
                // Flexible filament compresses in the tube; long fast
                // retractions just tangle it.
                "TPU" => (2.0, 20.0),
                _ => (5.0, 40.0),
            };
            self.retract_length = Some(len);
            self.retract_speed = Some(speed);
        }
        self
    }

    /// TPU buckles in a Bowden tube unless it is printed slowly.
    pub fn struggles_in_bowden(&self) -> bool {
        self.filament_type.eq_ignore_ascii_case("TPU")
    }

    /// ABS and ASA warp and crack without an enclosure.
    pub fn needs_enclosure(&self) -> bool {
        matches!(self.filament_type.to_ascii_uppercase().as_str(), "ABS" | "ASA")
    }
}

#[derive(Clone, Debug)]
pub struct ProcessSettings {
    pub name: String,
    /// Layer thickness measured perpendicular to the layer, mm.
    pub layer_height: f64,
    pub line_width: f64,
    pub outer_wall_width: f64,
    pub first_layer_width: f64,
    pub wall_count: u32,
    pub wall_order: WallOrder,
    pub top_layers: u32,
    pub bottom_layers: u32,
    /// Solid thickness against the belt surface, mm.
    pub belt_floor_thickness: f64,
    pub infill_density: f64,
    pub infill_pattern: InfillPattern,
    pub infill_wall_overlap: f64,
    pub seam: SeamMode,
    pub gap_fill: bool,
    pub thin_walls: bool,
    /// Arachne-style walls: in sections too thin for walls plus infill, the
    /// line count follows the thickness and every line (loops included)
    /// changes width to share it evenly. Off: fixed-width loops and zig-zag
    /// gap fill.
    pub variable_width: bool,
    /// Narrowest line the variable-width code will print, mm.
    pub min_line_width: f64,
    /// Widest variable-width line, as a multiple of the line width.
    pub max_line_width_factor: f64,

    // adaptive layer height
    pub adaptive_layers: bool,
    pub adaptive_min_height: f64,
    pub adaptive_max_height: f64,
    /// Largest acceptable stair-step on sloped surfaces, mm. Smaller = finer.
    pub adaptive_max_cusp: f64,

    // bridges
    pub bridge_detection: bool,
    pub bridge_speed: f64,
    pub bridge_flow: f64,
    /// Treat the first N layers of each part as initial layers (slow, wide).
    pub initial_layers: u32,
    /// Distance from the belt (along the gantry) printed at belt-contact speed, mm.
    pub belt_contact_band: f64,
    pub belt_contact_flow: f64,

    // speeds, mm/s
    pub outer_wall_speed: f64,
    pub inner_wall_speed: f64,
    pub infill_speed: f64,
    pub solid_infill_speed: f64,
    pub top_speed: f64,
    pub support_speed: f64,
    pub gap_fill_speed: f64,
    pub initial_layer_speed: f64,
    pub belt_contact_speed: f64,
    pub overhang_speed: f64,
    pub small_perimeter_speed: f64,
    pub small_perimeter_threshold: f64,

    // accelerations, mm/s²
    pub outer_wall_accel: f64,
    pub inner_wall_accel: f64,
    pub infill_accel: f64,
    pub top_accel: f64,
    pub initial_layer_accel: f64,

    // supports
    pub support_enabled: bool,
    pub support_style: SupportStyle,
    pub support_angle: f64,
    pub support_density: f64,
    pub support_xy_gap: f64,
    pub support_interface_layers: u32,
    pub support_min_area: f64,
    /// Undersides with the model this close beneath them (the ceiling of a
    /// hole, a short gap) get no support, mm; 0 supports every one. Such
    /// supports stand on the model and are hard to get out.
    pub support_skip_gap: f64,
    /// Tree supports: branch tip diameter, widest trunk, max lean from
    /// vertical (degrees) and spacing of tips under an overhang.
    pub tree_tip_diameter: f64,
    pub tree_max_diameter: f64,
    pub tree_branch_angle: f64,
    pub tree_tip_spacing: f64,

    // batch production on the belt
    pub copies: u32,
    pub copy_gap: f64,

    pub ironing: bool,
    pub ironing_flow: f64,
    pub ironing_speed: f64,

    /// Wavy infill: sparse infill rides back and forth along the belt in a
    /// gentle egg-crate wave, the same in every layer, so the layers nest
    /// into each other instead of lying flat on one another. The waves fade
    /// out near walls and at the ends of each line, and those lines slow
    /// down so the belt never has to move faster than it can.
    pub wavy_infill: bool,
    /// Wave height either side of the layer, as a fraction of the layer's
    /// step along the belt (0..0.5).
    pub wavy_infill_amplitude: f64,
    /// Distance between wave crests, mm.
    pub wavy_infill_wavelength: f64,

    // seams
    /// Scarf seam: outer loops start thin and ramp up to full flow over
    /// `scarf_length`, then the end tapers off over the ramp, hiding the seam.
    /// The nozzle stays at the layer: a height ramp would run the belt backwards.
    pub scarf_seam: bool,
    pub scarf_length: f64,
    /// Flow the ramp starts at, as a fraction of full (the key keeps its old name).
    pub scarf_start_height: f64,
    pub scarf_steps: u32,

    // fuzzy skin
    pub fuzzy_skin: bool,
    /// How far the outer wall wanders in and out, mm.
    pub fuzzy_thickness: f64,
    /// Distance between fuzzy points, mm.
    pub fuzzy_point_distance: f64,

    // belt grip
    pub brim_type: BrimType,
    pub brim_width: f64,
    pub ear_diameter: f64,
    pub brim_gap: f64,

    /// Layer height used where the model is painted "fine layers", mm.
    pub painted_layer_height: f64,
    /// Lightning infill: how far branches may lean per layer, degrees.
    pub lightning_angle: f64,
}
record!(ProcessSettings {
    name, layer_height, line_width, outer_wall_width, first_layer_width, wall_count, wall_order, top_layers, bottom_layers, belt_floor_thickness, infill_density, infill_pattern, infill_wall_overlap, seam, gap_fill, thin_walls, variable_width, min_line_width, max_line_width_factor, adaptive_layers, adaptive_min_height, adaptive_max_height, adaptive_max_cusp, bridge_detection, bridge_speed, bridge_flow, initial_layers, belt_contact_band, belt_contact_flow, outer_wall_speed, inner_wall_speed, infill_speed, solid_infill_speed, top_speed, support_speed, gap_fill_speed, initial_layer_speed, belt_contact_speed, overhang_speed, small_perimeter_speed, small_perimeter_threshold, outer_wall_accel, inner_wall_accel, infill_accel, top_accel, initial_layer_accel, support_enabled, support_style, support_angle, support_density, support_xy_gap, support_interface_layers, support_min_area, support_skip_gap, tree_tip_diameter, tree_max_diameter, tree_branch_angle, tree_tip_spacing, copies, copy_gap, ironing, ironing_flow, ironing_speed, wavy_infill, wavy_infill_amplitude, wavy_infill_wavelength, scarf_seam, scarf_length, scarf_start_height, scarf_steps, fuzzy_skin, fuzzy_thickness, fuzzy_point_distance, brim_type, brim_width, ear_diameter, brim_gap, painted_layer_height, lightning_angle,
});

impl Default for ProcessSettings {
    fn default() -> Self {
        ProcessSettings {
            name: "0.20mm Standard".into(),
            layer_height: 0.2,
            line_width: 0.45,
            outer_wall_width: 0.42,
            first_layer_width: 0.5,
            wall_count: 3,
            wall_order: WallOrder::InnerOuterInner,
            top_layers: 5,
            bottom_layers: 4,
            belt_floor_thickness: 0.8,
            infill_density: 0.15,
            infill_pattern: InfillPattern::Gyroid,
            infill_wall_overlap: 0.15,
            seam: SeamMode::Aligned,
            gap_fill: true,
            thin_walls: true,
            variable_width: true,
            min_line_width: 0.2,
            max_line_width_factor: 1.6,
            adaptive_layers: false,
            adaptive_min_height: 0.08,
            adaptive_max_height: 0.28,
            adaptive_max_cusp: 0.15,
            bridge_detection: true,
            bridge_speed: 30.0,
            bridge_flow: 0.95,
            initial_layers: 3,
            belt_contact_band: 0.6,
            belt_contact_flow: 1.05,
            outer_wall_speed: 120.0,
            inner_wall_speed: 180.0,
            infill_speed: 220.0,
            solid_infill_speed: 160.0,
            top_speed: 120.0,
            support_speed: 80.0,
            gap_fill_speed: 80.0,
            initial_layer_speed: 35.0,
            belt_contact_speed: 40.0,
            overhang_speed: 30.0,
            small_perimeter_speed: 50.0,
            small_perimeter_threshold: 15.0,
            // Conservative until input shaping is tuned on the Sonic Pad.
            outer_wall_accel: 1500.0,
            inner_wall_accel: 2500.0,
            infill_accel: 3000.0,
            top_accel: 1500.0,
            initial_layer_accel: 600.0,
            support_enabled: false,
            support_style: SupportStyle::Grid,
            support_angle: 55.0,
            support_density: 0.18,
            support_xy_gap: 0.6,
            support_interface_layers: 2,
            support_min_area: 1.0,
            support_skip_gap: 0.0,
            tree_tip_diameter: 2.0,
            tree_max_diameter: 12.0,
            tree_branch_angle: 40.0,
            tree_tip_spacing: 6.0,
            copies: 1,
            copy_gap: 10.0,
            ironing: false,
            ironing_flow: 0.12,
            ironing_speed: 40.0,
            wavy_infill: false,
            wavy_infill_amplitude: 0.4,
            wavy_infill_wavelength: 10.0,
            scarf_seam: false,
            scarf_length: 10.0,
            scarf_start_height: 0.0,
            scarf_steps: 10,
            fuzzy_skin: false,
            fuzzy_thickness: 0.3,
            fuzzy_point_distance: 0.8,
            brim_type: BrimType::None,
            brim_width: 5.0,
            ear_diameter: 10.0,
            brim_gap: 0.1,
            painted_layer_height: 0.08,
            lightning_angle: 40.0,
        }
    }
}

impl ProcessSettings {
    pub fn detail() -> Self {
        ProcessSettings {
            name: "0.12mm Fine Detail".into(),
            layer_height: 0.12,
            line_width: 0.42,
            outer_wall_width: 0.4,
            wall_count: 3,
            top_layers: 7,
            bottom_layers: 6,
            outer_wall_speed: 60.0,
            inner_wall_speed: 120.0,
            infill_speed: 180.0,
            solid_infill_speed: 120.0,
            top_speed: 80.0,
            outer_wall_accel: 1000.0,
            inner_wall_accel: 2000.0,
            small_perimeter_speed: 30.0,
            overhang_speed: 20.0,
            seam: SeamMode::Aligned,
            adaptive_min_height: 0.06,
            adaptive_max_height: 0.16,
            adaptive_max_cusp: 0.08,
            bridge_speed: 25.0,
            ..Default::default()
        }
    }

    pub fn speed() -> Self {
        ProcessSettings {
            name: "0.28mm Speed".into(),
            layer_height: 0.28,
            line_width: 0.5,
            outer_wall_width: 0.45,
            wall_count: 2,
            top_layers: 4,
            bottom_layers: 3,
            infill_density: 0.12,
            infill_pattern: InfillPattern::Grid,
            outer_wall_speed: 150.0,
            inner_wall_speed: 220.0,
            infill_speed: 260.0,
            solid_infill_speed: 200.0,
            outer_wall_accel: 2000.0,
            inner_wall_accel: 3000.0,
            ..Default::default()
        }
    }

    pub fn presets() -> Vec<ProcessSettings> {
        vec![Self::detail(), Self::default(), Self::speed()]
    }
}

/// Per-object changes on top of the process profile. `None` = use the profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectOverrides {
    pub wall_count: Option<u32>,
    pub top_layers: Option<u32>,
    pub bottom_layers: Option<u32>,
    pub infill_density: Option<f64>,
    pub infill_pattern: Option<InfillPattern>,
    pub support_enabled: Option<bool>,
    pub seam: Option<SeamMode>,
    pub ironing: Option<bool>,
    /// Flow ratio for this object only (used by the flow calibration).
    pub flow_ratio: Option<f64>,
    pub fuzzy_skin: Option<bool>,
    pub scarf_seam: Option<bool>,
    pub wavy_infill: Option<bool>,
}
record!(ObjectOverrides {
    wall_count, top_layers, bottom_layers, infill_density, infill_pattern, support_enabled, seam, ironing, flow_ratio, fuzzy_skin, scarf_seam, wavy_infill,
});

impl ObjectOverrides {
    pub fn is_empty(&self) -> bool {
        *self == ObjectOverrides::default()
    }

    pub fn apply(&self, p: &ProcessSettings) -> ProcessSettings {
        let mut q = p.clone();
        if let Some(v) = self.wall_count {
            q.wall_count = v;
        }
        if let Some(v) = self.top_layers {
            q.top_layers = v;
        }
        if let Some(v) = self.bottom_layers {
            q.bottom_layers = v;
        }
        if let Some(v) = self.infill_density {
            q.infill_density = v;
        }
        if let Some(v) = self.infill_pattern {
            q.infill_pattern = v;
        }
        if let Some(v) = self.support_enabled {
            q.support_enabled = v;
        }
        if let Some(v) = self.seam {
            q.seam = v;
        }
        if let Some(v) = self.ironing {
            q.ironing = v;
        }
        if let Some(v) = self.fuzzy_skin {
            q.fuzzy_skin = v;
        }
        if let Some(v) = self.scarf_seam {
            q.scarf_seam = v;
        }
        if let Some(v) = self.wavy_infill {
            q.wavy_infill = v;
        }
        q
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub printer: PrinterSettings,
    pub material: MaterialSettings,
    pub process: ProcessSettings,
}
record!(Settings {
    printer, material, process,
});

impl Default for Settings {
    fn default() -> Self {
        let printer = PrinterSettings::default();
        // Material starting values depend on the extruder type.
        let material = MaterialSettings::default().for_extruder(printer.bowden);
        Settings { printer, material, process: ProcessSettings::default() }
    }
}

/// A number for messages: up to 3 decimals, no trailing zeros.
fn num(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

impl Settings {
    pub fn to_toml(&self) -> String {
        config::to_string(self)
    }
    pub fn from_toml(s: &str) -> Result<Self, config::Error> {
        let mut st: Settings = config::from_str(s)?;
        st.migrate();
        Ok(st)
    }

    /// Settings that can't work, as messages ("Layer height (layer_height)
    /// is 0; it must be 0.04 to 0.4 mm"). Slicing refuses while any are
    /// left: a zero layer height or line width would mean endless layers or
    /// lines, a NaN breaks the geometry, a zero speed makes broken G-code.
    /// The ranges are wide; only impossible or machine-breaking values fail.
    pub fn problems(&self) -> Vec<String> {
        let (pr, m, p) = (&self.printer, &self.material, &self.process);
        let nz = pr.nozzle_diameter;
        let hot = if pr.firmware == Firmware::Marlin { 260.0 } else { 250.0 };
        let mut out = Vec::new();
        if !(pr.belt_direction.abs() > 0.0) {
            out.push("Belt direction (belt_direction) must be 1 or -1".into());
        }
        let mut at = |name: &str, key: &str, v: f64, lo: f64, hi: f64, unit: &str| {
            if !(v >= lo && v <= hi) {
                out.push(format!("{name} ({key}) is {}; it must be {} to {}{unit}", num(v), num(lo), num(hi)));
            }
        };
        // Printer. The machine limits match the self-check's.
        at("Belt width", "bed_width", pr.bed_width, 10.0, crate::check::MACHINE_X_MAX, " mm");
        at("Gantry travel", "gantry_travel", pr.gantry_travel, 10.0, crate::check::MACHINE_Y_MAX, " mm");
        at("Gantry angle", "gantry_angle", pr.gantry_angle, 10.0, 80.0, "°");
        at("Belt scale", "belt_scale", pr.belt_scale, 0.5, 2.0, "");
        at("Nozzle diameter", "nozzle_diameter", nz, 0.1, 1.5, " mm");
        at("Filament diameter", "filament_diameter", pr.filament_diameter, 1.0, 3.5, " mm");
        at("Max acceleration", "max_accel", pr.max_accel, 10.0, 50_000.0, " mm/s²");
        at("Max speed", "max_speed", pr.max_speed, 5.0, 1000.0, " mm/s");
        at("Travel speed", "travel_speed", pr.travel_speed, 5.0, 1000.0, " mm/s");
        at("Travel acceleration", "travel_accel", pr.travel_accel, 10.0, 50_000.0, " mm/s²");
        at("Square corner velocity", "square_corner_velocity", pr.square_corner_velocity, 0.0, 100.0, " mm/s");
        at("Retraction length", "retract_length", pr.retract_length, 0.0, 20.0, " mm");
        at("Retraction speed", "retract_speed", pr.retract_speed, 1.0, 200.0, " mm/s");
        at("Extra prime", "deretract_extra", pr.deretract_extra, -2.0, 5.0, " mm");
        at("Retract above travel", "retract_min_travel", pr.retract_min_travel, 0.0, 100.0, " mm");
        at("Wipe distance", "wipe_distance", pr.wipe_distance, 0.0, 20.0, " mm");
        at("Arc tolerance", "arc_tolerance", pr.arc_tolerance, 0.0, 1.0, " mm");
        // Material.
        at("Nozzle temperature", "nozzle_temp", m.nozzle_temp, 170.0, hot, " °C");
        at("First layer temperature", "first_layer_nozzle_temp", m.first_layer_nozzle_temp, 170.0, hot, " °C");
        at("Belt temperature", "bed_temp", m.bed_temp, 0.0, 110.0, " °C");
        at("Max volumetric flow", "max_volumetric_flow", m.max_volumetric_flow, 0.5, 60.0, " mm³/s");
        at("Flow ratio", "flow_ratio", m.flow_ratio, 0.5, 1.5, "");
        at("Density", "density", m.density, 0.1, 20.0, " g/cm³");
        at("Cost", "cost_per_kg", m.cost_per_kg, 0.0, 100_000.0, " per kg");
        at("Pressure advance", "pressure_advance", m.pressure_advance, 0.0, 2.0, "");
        at("Fan minimum", "fan_min", m.fan_min, 0.0, 100.0, " %");
        at("Fan maximum", "fan_max", m.fan_max, 0.0, 100.0, " %");
        at("Fan off for layers", "fan_off_first_layers", m.fan_off_first_layers as f64, 0.0, 1000.0, "");
        at("Minimum layer time", "min_layer_time", m.min_layer_time, 0.0, 600.0, " s");
        at("Minimum print speed", "min_print_speed", m.min_print_speed, 1.0, 500.0, " mm/s");
        at("Bridge fan", "bridge_fan", m.bridge_fan, 0.0, 100.0, " %");
        at("Overhang fan", "overhang_fan", m.overhang_fan, 0.0, 100.0, " %");
        at("Support interface fan", "support_interface_fan", m.support_interface_fan, 0.0, 100.0, " %");
        at("Full fan below layer time", "full_fan_layer_time", m.full_fan_layer_time, 0.0, 600.0, " s");
        if let Some(v) = m.retract_length {
            at("Material retraction length", "retract_length", v, 0.0, 20.0, " mm");
        }
        if let Some(v) = m.retract_speed {
            at("Material retraction speed", "retract_speed", v, 1.0, 200.0, " mm/s");
        }
        // Process: sizes relative to the nozzle.
        at("Layer height", "layer_height", p.layer_height, 0.04, nz, " mm");
        at("Line width", "line_width", p.line_width, 0.5 * nz, 2.5 * nz, " mm");
        at("Outer wall width", "outer_wall_width", p.outer_wall_width, 0.5 * nz, 2.5 * nz, " mm");
        at("First layer width", "first_layer_width", p.first_layer_width, 0.5 * nz, 2.5 * nz, " mm");
        at("Thinnest line", "min_line_width", p.min_line_width, 0.05, p.line_width.max(0.05), " mm");
        at("Widest line (× line width)", "max_line_width_factor", p.max_line_width_factor, 1.0, 4.0, "");
        at("Adaptive thinnest layer", "adaptive_min_height", p.adaptive_min_height, 0.02, nz, " mm");
        at("Adaptive thickest layer", "adaptive_max_height", p.adaptive_max_height, p.adaptive_min_height.max(0.02), nz, " mm");
        at("Adaptive cusp", "adaptive_max_cusp", p.adaptive_max_cusp, 0.01, 1.0, " mm");
        at("Painted fine layer height", "painted_layer_height", p.painted_layer_height, 0.02, nz, " mm");
        at("Walls", "wall_count", p.wall_count as f64, 0.0, 50.0, "");
        at("Top layers", "top_layers", p.top_layers as f64, 0.0, 100.0, "");
        at("Bottom layers", "bottom_layers", p.bottom_layers as f64, 0.0, 100.0, "");
        at("Belt floor thickness", "belt_floor_thickness", p.belt_floor_thickness, 0.0, 20.0, " mm");
        at("Infill density", "infill_density", p.infill_density, 0.0, 1.0, "");
        at("Infill/wall overlap", "infill_wall_overlap", p.infill_wall_overlap, 0.0, 1.0, "");
        at("Bridge flow", "bridge_flow", p.bridge_flow, 0.2, 3.0, "");
        at("Initial layers", "initial_layers", p.initial_layers as f64, 0.0, 1000.0, "");
        at("Belt contact band", "belt_contact_band", p.belt_contact_band, 0.0, 10.0, " mm");
        at("Belt contact flow", "belt_contact_flow", p.belt_contact_flow, 0.5, 2.0, "");
        for (name, key, v) in [
            ("Bridge speed", "bridge_speed", p.bridge_speed),
            ("Outer wall speed", "outer_wall_speed", p.outer_wall_speed),
            ("Inner wall speed", "inner_wall_speed", p.inner_wall_speed),
            ("Infill speed", "infill_speed", p.infill_speed),
            ("Solid infill speed", "solid_infill_speed", p.solid_infill_speed),
            ("Top surface speed", "top_speed", p.top_speed),
            ("Support speed", "support_speed", p.support_speed),
            ("Gap fill speed", "gap_fill_speed", p.gap_fill_speed),
            ("First layer speed", "initial_layer_speed", p.initial_layer_speed),
            ("Belt contact speed", "belt_contact_speed", p.belt_contact_speed),
            ("Overhang speed", "overhang_speed", p.overhang_speed),
            ("Small perimeter speed", "small_perimeter_speed", p.small_perimeter_speed),
            ("Ironing speed", "ironing_speed", p.ironing_speed),
        ] {
            at(name, key, v, 1.0, 1000.0, " mm/s");
        }
        for (name, key, v) in [
            ("Outer wall acceleration", "outer_wall_accel", p.outer_wall_accel),
            ("Inner wall acceleration", "inner_wall_accel", p.inner_wall_accel),
            ("Infill acceleration", "infill_accel", p.infill_accel),
            ("Top surface acceleration", "top_accel", p.top_accel),
            ("First layer acceleration", "initial_layer_accel", p.initial_layer_accel),
        ] {
            at(name, key, v, 10.0, 50_000.0, " mm/s²");
        }
        at("Small perimeter below", "small_perimeter_threshold", p.small_perimeter_threshold, 0.0, 1000.0, " mm");
        at("Support angle", "support_angle", p.support_angle, 5.0, 89.0, "°");
        at("Support density", "support_density", p.support_density, 0.01, 1.0, "");
        at("Support gap", "support_xy_gap", p.support_xy_gap, 0.0, 10.0, " mm");
        at("Support interface layers", "support_interface_layers", p.support_interface_layers as f64, 0.0, 20.0, "");
        at("Smallest support", "support_min_area", p.support_min_area, 0.0, 10_000.0, " mm²");
        at("Skip support under gaps", "support_skip_gap", p.support_skip_gap, 0.0, 100.0, " mm");
        at("Tree tip diameter", "tree_tip_diameter", p.tree_tip_diameter, 0.2, 20.0, " mm");
        at("Tree trunk diameter", "tree_max_diameter", p.tree_max_diameter, p.tree_tip_diameter.max(0.2), 100.0, " mm");
        at("Tree branch angle", "tree_branch_angle", p.tree_branch_angle, 0.0, 80.0, "°");
        at("Tree tip spacing", "tree_tip_spacing", p.tree_tip_spacing, 0.5, 100.0, " mm");
        at("Copies", "copies", p.copies as f64, 0.0, 1000.0, "");
        at("Gap between copies", "copy_gap", p.copy_gap, 0.0, 1000.0, " mm");
        at("Ironing flow", "ironing_flow", p.ironing_flow, 0.0, 1.0, "");
        at("Wavy infill amplitude", "wavy_infill_amplitude", p.wavy_infill_amplitude, 0.0, 10.0, " mm");
        at("Wavy infill wavelength", "wavy_infill_wavelength", p.wavy_infill_wavelength, 0.5, 1000.0, " mm");
        at("Scarf length", "scarf_length", p.scarf_length, 0.0, 100.0, " mm");
        at("Scarf start flow", "scarf_start_height", p.scarf_start_height, 0.0, 1.0, "");
        at("Scarf steps", "scarf_steps", p.scarf_steps as f64, 1.0, 100.0, "");
        at("Fuzzy skin thickness", "fuzzy_thickness", p.fuzzy_thickness, 0.0, 5.0, " mm");
        at("Fuzzy skin point distance", "fuzzy_point_distance", p.fuzzy_point_distance, 0.1, 50.0, " mm");
        at("Brim width", "brim_width", p.brim_width, 0.0, 100.0, " mm");
        at("Mouse ear diameter", "ear_diameter", p.ear_diameter, 1.0, 100.0, " mm");
        at("Brim gap", "brim_gap", p.brim_gap, 0.0, 5.0, " mm");
        at("Lightning angle", "lightning_angle", p.lightning_angle, 5.0, 85.0, "°");
        out
    }

    /// Settings read from a file someone else may have made keep this
    /// computer's Sonic Pad address, and (with `gcode`) its start and end
    /// G-code too: that text runs on the printer as it stands. `own` is the
    /// printer in use; if it speaks another firmware than the file, that
    /// firmware's default G-code is used. True when the file's G-code was
    /// left out.
    pub fn keep_machine(&mut self, own: &PrinterSettings, gcode: bool) -> bool {
        let pr = &mut self.printer;
        pr.moonraker_host = own.moonraker_host.clone();
        if !gcode {
            return false;
        }
        let (start, end) = if own.firmware == pr.firmware {
            (own.start_gcode.clone(), own.end_gcode.clone())
        } else {
            let start = match pr.firmware {
                Firmware::Klipper => DEFAULT_START_KLIPPER,
                Firmware::Marlin => DEFAULT_START_MARLIN,
            };
            (start.to_string(), DEFAULT_END.to_string())
        };
        let differed = pr.start_gcode != start || pr.end_gcode != end;
        pr.start_gcode = start;
        pr.end_gcode = end;
        differed
    }

    /// Bring settings saved by older versions up to date.
    pub fn migrate(&mut self) {
        let pr = &mut self.printer;
        if OLD_DEFAULTS.contains(&pr.start_gcode.as_str()) {
            pr.start_gcode = match pr.firmware {
                Firmware::Klipper => DEFAULT_START_KLIPPER.into(),
                Firmware::Marlin => DEFAULT_START_MARLIN.into(),
            };
        }
        if OLD_DEFAULTS.contains(&pr.end_gcode.as_str()) {
            pr.end_gcode = DEFAULT_END.into();
        }
    }

    /// Belt (Z) advance between layers so that the perpendicular layer
    /// thickness equals `layer_height`.
    pub fn belt_step(&self) -> f64 {
        self.process.layer_height / self.printer.gantry_angle.to_radians().sin()
    }

    /// Retraction length and speed, letting the material override the printer.
    pub fn retraction(&self) -> (f64, f64) {
        (
            self.material.retract_length.unwrap_or(self.printer.retract_length),
            self.material.retract_speed.unwrap_or(self.printer.retract_speed),
        )
    }

    pub fn with_overrides(&self, o: &ObjectOverrides) -> Settings {
        let mut material = self.material.clone();
        if let Some(f) = o.flow_ratio {
            material.flow_ratio = f;
        }
        Settings { printer: self.printer.clone(), material, process: o.apply(&self.process) }
    }
}

#[cfg(test)]
mod tests {
    /// Start and end G-code saved before the belt-direction placeholders
    /// are brought up to date when loaded.
    #[test]
    fn stored_belt_moves_are_upgraded() {
        let mut s = Settings::default();
        s.printer.start_gcode = OLD_DEFAULTS[0].into();
        s.printer.end_gcode = OLD_DEFAULTS[2].into();
        assert!(s.printer.start_gcode.contains("G1 Z3 F300"));
        s.migrate();
        assert_eq!(s.printer.start_gcode, DEFAULT_START_KLIPPER);
        assert_eq!(s.printer.end_gcode, DEFAULT_END);
    }

    use super::*;
    #[test]
    fn toml_roundtrip() {
        let s = Settings::default();
        let t = s.to_toml();
        let s2 = Settings::from_toml(&t).unwrap();
        assert_eq!(s2.process.wall_count, s.process.wall_count);
        assert!((s.belt_step() - 0.2 * 2f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn bowden_starting_values() {
        let p = PrinterSettings::default();
        assert!(p.bowden && p.retract_length >= 4.0);
        // An old saved profile without the field loads as Bowden (the CR-30).
        let s = Settings::from_toml("[printer]\nretract_length = 0.8\n").unwrap();
        assert!(s.printer.bowden);
        for m in MaterialSettings::presets_for(true) {
            if m.struggles_in_bowden() {
                assert_eq!(m.pressure_advance, 0.0);
            } else {
                assert!((0.4..=0.7).contains(&m.pressure_advance), "{}", m.name);
            }
            if let Some(r) = m.retract_length {
                assert!(r >= 2.0, "{}", m.name);
            }
        }
        assert!((Settings::default().material.pressure_advance - 0.5).abs() < 1e-9);
        // Direct drive keeps the presets as they are.
        let direct: Vec<f64> = MaterialSettings::presets_for(false).iter().map(|m| m.pressure_advance).collect();
        let plain: Vec<f64> = MaterialSettings::presets().iter().map(|m| m.pressure_advance).collect();
        assert_eq!(direct, plain);
    }
}
