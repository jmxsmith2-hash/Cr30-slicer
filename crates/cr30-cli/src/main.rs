//! Command-line front end: `cr30-slice model.stl -o model.gcode [options]`

use cr30_core::gcode::fmt_time;
use cr30_core::settings::ProcessSettings;
use cr30_core::{Mesh, Plate, PlateObject, Settings};
use std::path::PathBuf;

const HELP: &str = "\
cr30-slice: belt-native slicer for the Creality CR-30

USAGE:
  cr30-slice <model.stl|model.obj|model.3mf> [more models...] [options]

  Several models are arranged on the belt together. A 3MF project saved by
  CR30 Slicer keeps its placement, per-object settings, paint and profile.

OPTIONS:
  -o, --output <file>      G-code output (default: <model>.gcode)
  -c, --config <file>      Settings TOML (from the GUI or --dump-config)
  --preset <name>          detail | standard | speed
  --layer <mm>             Layer height
  --infill <percent>       Infill density, e.g. 15
  --walls <n>              Wall count
  --supports               Enable belt supports
  --tree                   Tree supports (implies --supports)
  --skip-gap <mm>          No support in hole ceilings and gaps up to this
                           high above the model (e.g. 6 for bolt holes)
  --adaptive               Adaptive layer height
  --arcs                   Arc fitting (G2/G3); Klipper needs [gcode_arcs]
  --material <name>        pla | silk | petg | tpu | abs | asa
  --save-project <file>    Also save a 3MF project (models + settings)
  --copies <n>             Print n copies one after another down the belt
  --rotate <axis>:<deg>    Rotate the model, e.g. x:90 (repeatable)
  --scale <factor>         Uniform scale
  --orient                 Turn each model the way that needs the least
                           support on the belt (after --rotate)
  --infill-pattern <name>  rectilinear | grid | gyroid | honeycomb | cubic |
                           adaptive-cubic | lightning
  --brim <type>            outer | ears (mouse ears at the corners) | none
  --scarf                  Scarf seams (seam tapers in, nearly invisible)
  --fuzzy                  Fuzzy skin on outer walls
  --wavy                   Wavy infill (the belt rides back and forth under it)
  --wavy-test              Slice two test bars, plain vs wavy infill, side by side
  --calibrate <test>       Slice a calibration print instead of a model:
                           flow | pa | temp | retraction | belt
  --no-repair              Don't repair the meshes on load
  --inspect <file.gcode>   Read a G-code file and print its stats
  --check <file.gcode>     Replay a G-code file and report problems (bounds,
                           belt direction, extrusion, heating, commands)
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

/// Settings before the command-line options: a CR30 project's own profile
/// (when it is the only input), else the -c file, else the defaults; then
/// the preset's process settings.
fn base_settings(inputs: &[PathBuf], config: Option<&str>, preset: Option<&str>) -> Result<Settings, String> {
    let mut s = Settings::default();
    if let Some(p) = config {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
        s = Settings::from_toml(&t).map_err(|e| format!("{p}: {e}"))?;
    } else if let [only] = inputs {
        if only.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("3mf")) {
            let data = std::fs::read(only).map_err(|e| format!("{}: {e}", only.display()))?;
            if let Some(mut ps) = cr30_core::project::load_3mf(&data).ok().and_then(|p| p.settings) {
                if ps.keep_machine(&s.printer, true) {
                    eprintln!("note: used the default start and end G-code, not the project's (pass -c with a profile to use your own)");
                }
                s = ps;
            }
        }
    }
    if let Some(v) = preset {
        s.process = match v {
            "detail" => ProcessSettings::detail(),
            "speed" => ProcessSettings::speed(),
            "standard" => ProcessSettings::default(),
            other => return Err(format!("unknown preset {other}: use detail, standard or speed")),
        };
    }
    Ok(s)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        return Ok(());
    }
    let mut settings = Settings::default();
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut project_out: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut rotations: Vec<(usize, f64)> = Vec::new();
    let mut scale: f64 = 1.0;
    let mut orient = false;
    let mut calibrate: Option<cr30_core::calibration::CalibrationKind> = None;
    let mut wavy_test = false;
    let mut repair = true;
    let next = |i: &mut usize| -> Result<String, String> {
        *i += 1;
        args.get(*i).cloned().ok_or_else(|| format!("missing value for {}", args[*i - 1]))
    };
    // Two passes. The first finds the inputs, -c and --preset; the base
    // settings come from those (a project's own profile, then -c, then the
    // preset), and the second pass applies every other option on top, so
    // their order on the command line doesn't matter.
    let (mut config, mut preset): (Option<String>, Option<String>) = (None, None);
    for pass in 0..2 {
    if pass == 1 {
        settings = base_settings(&inputs, config.as_deref(), preset.as_deref())?;
        inputs.clear();
        rotations.clear();
    }
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-o" | "--output" => output = Some(next(&mut i)?.into()),
            "-c" | "--config" => config = Some(next(&mut i)?),
            "--preset" => preset = Some(next(&mut i)?),
            "--check" | "--inspect" if pass == 0 => {
                next(&mut i)?;
            }
            "--dump-config" if pass == 0 => {}
            "--layer" => settings.process.layer_height = parse(&next(&mut i)?)?,
            "--infill" => settings.process.infill_density = parse::<f64>(&next(&mut i)?)? / 100.0,
            "--walls" => settings.process.wall_count = parse(&next(&mut i)?)?,
            "--supports" => settings.process.support_enabled = true,
            "--tree" => {
                settings.process.support_enabled = true;
                settings.process.support_style = cr30_core::settings::SupportStyle::Tree;
            }
            "--adaptive" => settings.process.adaptive_layers = true,
            "--arcs" => settings.printer.arc_fitting = true,
            "--save-project" => project_out = Some(next(&mut i)?.into()),
            "--material" => {
                use cr30_core::settings::MaterialSettings as M;
                settings.material = match next(&mut i)?.to_ascii_lowercase().as_str() {
                    "pla" => M::pla(),
                    "silk" | "silk-pla" => M::silk_pla(),
                    "petg" => M::petg(),
                    "tpu" => M::tpu(),
                    "abs" => M::abs(),
                    "asa" => M::asa(),
                    other => return Err(format!("unknown material {other}")),
                }
                .for_extruder(settings.printer.bowden);
            }
            "--copies" => settings.process.copies = parse(&next(&mut i)?)?,
            "--skip-gap" => settings.process.support_skip_gap = parse(&next(&mut i)?)?,
            "--scale" => scale = parse(&next(&mut i)?)?,
            "--orient" => orient = true,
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
            "--infill-pattern" => {
                use cr30_core::settings::InfillPattern as P;
                let v = next(&mut i)?.to_ascii_lowercase().replace(['_', ' '], "-");
                settings.process.infill_pattern = P::all()
                    .into_iter()
                    .find(|p| p.label().to_ascii_lowercase().replace(' ', "-") == v)
                    .ok_or_else(|| format!("unknown infill pattern {v}"))?;
            }
            "--brim" => {
                use cr30_core::settings::BrimType;
                settings.process.brim_type = match next(&mut i)?.to_ascii_lowercase().as_str() {
                    "outer" | "brim" => BrimType::Outer,
                    "ears" | "mouse-ears" => BrimType::MouseEars,
                    "none" | "off" => BrimType::None,
                    other => return Err(format!("unknown brim type {other}")),
                }
            }
            "--scarf" => settings.process.scarf_seam = true,
            "--fuzzy" => settings.process.fuzzy_skin = true,
            "--wavy" => settings.process.wavy_infill = true,
            "--wavy-test" => wavy_test = true,
            "--calibrate" => {
                let v = next(&mut i)?;
                calibrate = Some(
                    cr30_core::calibration::CalibrationKind::from_name(&v)
                        .ok_or_else(|| format!("unknown calibration {v}: use flow, pa, temp, retraction or belt"))?,
                );
            }
            "--no-repair" => repair = false,
            "--check" => {
                let p = next(&mut i)?;
                let t = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                let r = cr30_core::check::check_gcode(&t, &settings);
                eprint!("{r}");
                return if r.passed() { Ok(()) } else { Err("the self-check found problems".into()) };
            }
            "--inspect" => {
                let p = next(&mut i)?;
                let t = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                let r = cr30_core::gcode_import::import_gcode(&t, settings.printer.filament_diameter);
                for w in &r.warnings {
                    eprintln!("warning: {w}");
                }
                let st = &r.stats;
                println!("{}: {} layers ({})", p, st.layers, if r.planar { "flat bed" } else { "belt" });
                println!(
                    "moves-only time ~{} (no acceleration), filament {:.2} m / {:.1} g",
                    fmt_time(st.time_s),
                    st.filament_mm / 1000.0,
                    st.filament_g
                );
                if st.belt_length_mm > 0.0 {
                    println!("belt travel {:.0} mm", st.belt_length_mm);
                }
                return Ok(());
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
            other => inputs.push(other.into()),
        }
        i += 1;
    }
    }
    let job = if wavy_test {
        Some((cr30_core::calibration::wavy_test(&settings), "wavy-infill-test".to_string()))
    } else {
        calibrate.map(|kind| {
            let name = kind.label().to_ascii_lowercase().replace([' ', '&'], "-").replace("--", "-");
            (cr30_core::calibration::build(kind, &settings), name)
        })
    };
    if let Some((cal, name)) = job {
        eprintln!("{}\n", cal.instructions);
        let res = cr30_core::slice_plate(&cal.plate, &settings, &|_, _| {})?;
        for w in &res.warnings {
            eprintln!("warning: {w}");
        }
        let out = output.unwrap_or_else(|| PathBuf::from(format!("calibration-{name}.gcode")));
        std::fs::write(&out, &res.gcode).map_err(|e| format!("{}: {e}", out.display()))?;
        eprintln!("print time ~{}, wrote {}", fmt_time(res.stats.time_s), out.display());
        eprint!("{}", cr30_core::check::check_gcode(&res.gcode, &settings));
        return Ok(());
    }
    if inputs.is_empty() {
        return Err("no input model given".into());
    }
    let t0 = std::time::Instant::now();
    let tm = |label: &str| {
        if std::env::var("CR30_TIMING").is_ok() {
            eprintln!("[{:>7.1} ms] cli: {label}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let mut plate = Plate::default();
    let mut placed = true;
    for input in &inputs {
        let is_3mf = input.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("3mf"));
        if is_3mf {
            let data = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
            let proj = cr30_core::project::load_3mf(&data).map_err(|e| format!("{}: {e}", input.display()))?;
            // A CR30 project keeps its placement; its profile is already the
            // base the options were applied to.
            if proj.settings.is_none() || inputs.len() != 1 {
                placed = false;
            }
            plate.objects.extend(proj.plate.objects);
        } else {
            let mesh = Mesh::load(input).map_err(|e| format!("{}: {e}", input.display()))?;
            let name = input.file_stem().and_then(|s| s.to_str()).unwrap_or("Object").to_string();
            plate.objects.push(PlateObject::new(name, mesh));
            placed = false;
        }
    }
    tm("loaded");
    if repair {
        for o in &mut plate.objects {
            let rep = o.mesh.repair();
            if !rep.nothing_fixed() {
                eprintln!("{}: repaired: {}", o.name, rep.summary());
                // Paint is per triangle: it only still lines up if no
                // triangles were taken out (filled holes are added at the end).
                if rep.degenerate + rep.duplicates == 0 && !o.paint.is_empty() {
                    o.paint.resize(o.mesh.triangles.len(), 0);
                } else {
                    o.paint.clear();
                }
            }
        }
    }
    tm("repaired");
    let mut transformed = (scale - 1.0).abs() > 1e-9 || !rotations.is_empty();
    for o in &mut plate.objects {
        if (scale - 1.0).abs() > 1e-9 {
            o.mesh.scale([scale; 3]);
        }
        for (axis, deg) in &rotations {
            o.mesh.rotate(*axis, *deg);
        }
        if orient {
            use cr30_core::orient::Advice;
            match cr30_core::orient::best_orientation(&o.mesh, &settings) {
                Advice::Turn(r) => {
                    o.mesh.transform(&r.rotation);
                    transformed = true;
                    eprintln!(
                        "{}: turned for the belt: support faces {:.0} -> {:.0} mm², on the belt {:.0} -> {:.0} mm²",
                        o.name, r.before.support_area, r.after.support_area, r.before.contact_area, r.after.contact_area
                    );
                }
                Advice::Keep => eprintln!("{}: already stands well on the belt", o.name),
                Advice::FitsNoWay => eprintln!("{}: too big to fit any way round; scale it down", o.name),
            }
        }
    }
    if !placed || transformed {
        if plate.objects.len() == 1 {
            plate.objects[0].mesh.place_on_belt(settings.printer.bed_width);
        } else {
            plate.arrange(settings.printer.bed_width, 10.0);
        }
    }
    for o in &plate.objects {
        let b = o.mesh.bounds().size();
        eprintln!(
            "{}: {} triangles, {:.1} x {:.1} x {:.1} mm",
            o.name,
            o.mesh.triangles.len(),
            b[0],
            b[1],
            b[2]
        );
    }
    if let Some(pp) = &project_out {
        let bytes = cr30_core::project::save_3mf(&plate, &settings).map_err(|e| e.to_string())?;
        std::fs::write(pp, bytes).map_err(|e| format!("{}: {e}", pp.display()))?;
        eprintln!("saved project {}", pp.display());
    }
    let input = &inputs[0];
    tm("placed");
    let res = cr30_core::slice_plate(&plate, &settings, &|f, msg| {
        let _ = (f, msg);
    })?;
    for w in &res.warnings {
        eprintln!("warning: {w}");
    }
    let out = output.unwrap_or_else(|| input.with_extension("gcode"));
    tm("sliced");
    std::fs::write(&out, &res.gcode).map_err(|e| format!("{}: {e}", out.display()))?;
    tm("written");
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
    eprint!("{}", cr30_core::check::check_gcode(&res.gcode, &settings));
    tm("checked");
    Ok(())
}

fn parse<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("bad number: {s}"))
}
