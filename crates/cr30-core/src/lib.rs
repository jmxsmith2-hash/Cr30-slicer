//! CR30 Slicer core: a fast, belt-native slicer for the Creality CR-30.

pub mod belt;
pub mod gcode;
pub mod geom;
pub mod infill;
pub mod layers;
pub mod medial;
pub mod mesh;
pub mod paths;
pub mod pipeline;
pub mod project;
pub mod settings;
pub mod slice;
pub mod support;
pub mod walls;

pub use mesh::Mesh;
pub use pipeline::{slice, slice_plate, Plate, PlateObject, SliceResult};
pub use settings::Settings;
