//! Command-line front end: `cr30-slice model.stl -o model.gcode [options]`

use cr30_core::gcode::fmt_time;
use cr30_core::settings::ProcessSettings;
use cr30_core::{Mesh, Settings};
use std::path::PathBuf;

const HELP: &str = "\
cr30-slice: belt-native slicer for the Creality CR-30

USAGE:
  cr30-slice <model.stl|model.3mf> [options]

OPTIONS:
  -o, --output <file>      G-code output (default: <model>.gcode)
  -c, --config <file>      Settings TOML (from the GUI or --dump-config)
  --preset <name>          detail | standard | speed
  --layer <mm>             Layer height
  --infill <percent>       Infill density, e.g. 15
  --walls <n>              Wall count
  --supports               Enable belt supports
  --copies <n>             Print n copies one after another down the belt
  --rotate <axis>:<deg>    Rotate the model, e.g. x:90 (repeatable)
  --scale <factor>         Uniform scale
  --marlin                 Stock Marlin G-code instead of Klipper
  --dump-config            Print the default settings TOML and exit
  -h, --help               This help
";

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        return Ok(());
    }
    let mut settings = Settings::default();
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut rotations: Vec<(usize, f64)> = Vec::new();
    let mut scale: f64 = 1.0;
    let mut i = 0;
    let next = |i: &mut usize| -> Result<String, String> {
        *i += 1;
        args.get(*i).cloned().ok_or_else(|| format!("missing value for {}", args[*i - 1]))
    };
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-o" | "--output" => output = Some(next(&mut i)?.into()),
            "-c" | "--config" => {
                let p = next(&mut i)?;
                let t = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                settings = Settings::from_toml(&t).map_err(|e| format!("{p}: {e}"))?;
            }
            "--preset" => {
                settings.process = match next(&mut i)?.as_str() {
                    "detail" => ProcessSettings::detail(),
                    "speed" => ProcessSettings::speed(),
                    _ => ProcessSettings::default(),
                }
            }
            "--layer" => settings.process.layer_height = parse(&next(&mut i)?)?,
            "--infill" => settings.process.infill_density = parse::<f64>(&next(&mut i)?)? / 100.0,
            "--walls" => settings.process.wall_count = parse(&next(&mut i)?)?,
            "--supports" => settings.process.support_enabled = true,
            "--copies" => settings.process.copies = parse(&next(&mut i)?)?,
            "--scale" => scale = parse(&next(&mut i)?)?,
            "--rotate" => {
                let v = next(&mut i)?;
                let (ax, deg) = v.split_once(':').ok_or("use --rotate x:90")?;
                let axis = match ax {
                    "x" | "X" => 0,
                    "y" | "Y" => 1,
                    _ => 2,
                };
                rotations.push((axis, parse(deg)?));
            }
            "--marlin" => {
                settings.printer.firmware = cr30_core::settings::Firmware::Marlin;
                settings.printer.start_gcode = cr30_core::settings::DEFAULT_START_MARLIN.into();
            }
            "--dump-config" => {
                print!("{}", settings.to_toml());
                return Ok(());
            }
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            other => input = Some(other.into()),
        }
        i += 1;
    }
    let input = input.ok_or("no input model given")?;
    let mut mesh = Mesh::load(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    if (scale - 1.0).abs() > 1e-9 {
        mesh.scale([scale; 3]);
    }
    for (axis, deg) in rotations {
        mesh.rotate(axis, deg);
    }
    mesh.place_on_belt(settings.printer.bed_width);
    let b = mesh.bounds().size();
    eprintln!(
        "model: {} triangles, {:.1} x {:.1} x {:.1} mm",
        mesh.triangles.len(),
        b[0],
        b[1],
        b[2]
    );
    let res = cr30_core::slice(&mesh, &settings, &|f, msg| {
        let _ = (f, msg);
    })?;
    for w in &res.warnings {
        eprintln!("warning: {w}");
    }
    let out = output.unwrap_or_else(|| input.with_extension("gcode"));
    std::fs::write(&out, &res.gcode).map_err(|e| format!("{}: {e}", out.display()))?;
    let st = &res.stats;
    eprintln!("sliced in {} ms: {} layers", res.slice_ms, st.layers);
    eprintln!(
        "print time ~{}, filament {:.2} m / {:.1} g, belt travel {:.0} mm",
        fmt_time(st.time_s),
        st.filament_mm / 1000.0,
        st.filament_g,
        st.belt_length_mm
    );
    eprintln!("wrote {}", out.display());
    Ok(())
}

fn parse<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("bad number: {s}"))
}
