use cr30_core::*;
use std::time::Instant;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let mut m = Mesh::load(std::path::Path::new(&path)).unwrap();
    m.place_on_belt(200.0);
    let t = belt::BeltTransform::new(45.0);
    let mm = slice::MachineMesh::new(&m, &t);
    let layers = slice::slice_mesh(&mm, t.belt_step(0.2));
    let l = &layers[layers.len() / 2];
    let nv: usize = l.shapes.iter().flatten().map(|c| c.len()).sum();
    println!("mid layer: {} shapes, {} vertices", l.shapes.len(), nv);
    let t0 = Instant::now();
    for _ in 0..20 { let _ = geom::offset(&l.shapes, -0.21); }
    println!("offset: {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
    let simp: geom::Shapes = l.shapes.iter().map(|s| s.iter().map(|c| geom::simplify_closed(c, 0.0125)).collect()).collect();
    let nv2: usize = simp.iter().flatten().map(|c| c.len()).sum();
    println!("simplified: {} vertices", nv2);
    let t0 = Instant::now();
    for _ in 0..20 { let _ = geom::offset(&simp, -0.21); }
    println!("offset simplified: {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
    let t0 = Instant::now();
    let a = geom::translate(&simp, 0.0, 0.3);
    for _ in 0..20 { let _ = geom::intersection(&simp, &a); }
    println!("intersection: {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
}
