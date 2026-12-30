//! CR30 Slicer core: a fast, belt-native slicer for the Creality CR-30.

pub mod config;
pub mod deflate;
mod par;
pub mod belt;
pub mod brim;
pub mod calibration;
pub mod check;
mod clip;
mod delaunay;
pub mod gcode;
pub mod gcode_import;
pub mod geom;
pub mod infill;
pub mod layers;
pub mod level;
pub mod lightning;
pub mod medial;
pub mod mesh;
mod offset;
pub mod orient;
pub mod paths;
pub mod pipeline;
pub mod project;
pub mod repair;
pub mod settings;
pub mod slice;
pub mod support;
pub mod walls;
pub mod zip;
mod xml;

pub use mesh::Mesh;
pub use pipeline::{slice, slice_plate, Plate, PlateObject, SliceResult};
pub use settings::Settings;
