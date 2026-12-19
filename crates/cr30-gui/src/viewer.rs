//! OpenGL 3D view: belt, model and toolpath preview.

use egui_glow::glow::{self, HasContext};
use std::sync::{Arc, Mutex};

pub type Mat4 = [f32; 16];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [0.0; 16];
    for c in 0..4 {
        for rr in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + rr] * b[c * 4 + k];
            }
            r[c * 4 + rr] = s;
        }
    }
    r
}

fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fovy / 2.0).tan();
    let nf = 1.0 / (near - far);
    [
        f / aspect, 0.0, 0.0, 0.0,
        0.0, f, 0.0, 0.0,
        0.0, 0.0, (far + near) * nf, -1.0,
        0.0, 0.0, 2.0 * far * near * nf, 0.0,
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let f = norm(sub(target, eye));
    let s = norm(cross(f, up));
    let u = cross(s, f);
    [
        s[0], u[0], -f[0], 0.0,
        s[1], u[1], -f[1], 0.0,
        s[2], u[2], -f[2], 0.0,
        -dot(s, eye), -dot(u, eye), dot(f, eye), 1.0,
    ]
}

const FOVY: f32 = 0.75;

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub dist: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Camera { target: [100.0, 60.0, 20.0], yaw: -0.9, pitch: 0.55, dist: 320.0 }
    }
}

impl Camera {
    pub fn eye(&self) -> [f32; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        [
            self.target[0] + self.dist * cp * cy,
            self.target[1] + self.dist * cp * sy,
            self.target[2] + self.dist * sp,
        ]
    }

    pub fn matrices(&self, aspect: f32) -> (Mat4, [f32; 3]) {
        let eye = self.eye();
        let v = look_at(eye, self.target, [0.0, 0.0, 1.0]);
        let p = perspective(FOVY, aspect, (self.dist * 0.01).max(0.5), self.dist * 20.0 + 2000.0);
        (mul(&p, &v), eye)
    }

    /// World-space ray through a point of the view (ndc in -1..1, y up).
    pub fn ray(&self, ndc: [f32; 2], aspect: f32) -> ([f32; 3], [f32; 3]) {
        let eye = self.eye();
        let f = norm(sub(self.target, eye));
        let s = norm(cross(f, [0.0, 0.0, 1.0]));
        let u = cross(s, f);
        let th = (FOVY * 0.5).tan();
        let d = [
            f[0] + s[0] * ndc[0] * th * aspect + u[0] * ndc[1] * th,
            f[1] + s[1] * ndc[0] * th * aspect + u[1] * ndc[1] * th,
            f[2] + s[2] * ndc[0] * th * aspect + u[2] * ndc[1] * th,
        ];
        (eye, norm(d))
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.5, 1.5);
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let eye = self.eye();
        let f = norm(sub(self.target, eye));
        let s = norm(cross(f, [0.0, 0.0, 1.0]));
        let u = cross(s, f);
        let k = self.dist * 0.0015;
        for i in 0..3 {
            self.target[i] += (-s[i] * dx + u[i] * dy) * k;
        }
    }

    pub fn zoom(&mut self, amount: f32) {
        self.dist = (self.dist * (1.0 - amount * 0.0015).clamp(0.5, 1.5)).clamp(5.0, 5000.0);
    }

    pub fn frame(&mut self, min: [f32; 3], max: [f32; 3]) {
        self.target = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0, (min[2] + max[2]) / 2.0];
        let ext = ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2)).sqrt();
        self.dist = (ext * 1.6).max(60.0);
    }
}

#[derive(Clone, Copy)]
pub struct DrawParams {
    pub mvp: Mat4,
    pub eye: [f32; 3],
    pub layer_lo: f32,
    pub layer_hi: f32,
    pub show_mesh: bool,
    pub mesh_alpha: f32,
    pub show_paths: bool,
    /// Layer normal in world space (ribbon height direction).
    pub layer_normal: [f32; 3],
}

struct Buffer {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    count: i32,
    /// Instanced: `count` instances of 12 vertices.
    instanced: bool,
}

#[derive(Default)]
pub struct Gpu {
    mesh_prog: Option<glow::Program>,
    line_prog: Option<glow::Program>,
    ribbon_prog: Option<glow::Program>,
    mesh: Option<Buffer>,
    paths: Option<Buffer>,
    belt: Option<Buffer>,
    pub pending_mesh: Option<Vec<f32>>,
    /// Line vertices [pos col layer] or ribbon instances [a b w h col layer].
    pub pending_paths: Option<(Vec<f32>, bool)>,
    pub pending_belt: Option<Vec<f32>>,
    pub error: Option<String>,
    /// Set when the solid-toolpath shader is unavailable.
    pub ribbon_error: Option<String>,
}

pub type SharedGpu = Arc<Mutex<Gpu>>;

const MESH_VS: &str = r#"
in vec3 a_pos;
in vec3 a_nrm;
in vec4 a_col;
uniform mat4 u_mvp;
out vec3 v_nrm;
out vec3 v_pos;
out vec4 v_col;
void main() {
    v_nrm = a_nrm;
    v_pos = a_pos;
    v_col = a_col;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const MESH_FS: &str = r#"
in vec3 v_nrm;
in vec3 v_pos;
in vec4 v_col;
uniform vec3 u_eye;
uniform float u_alpha;
out vec4 o_col;
void main() {
    vec3 n = normalize(v_nrm);
    vec3 l = normalize(u_eye - v_pos);
    float d = abs(dot(n, l));
    vec3 base = v_col.rgb;
    // overhang tint (unpainted faces only): faces pointing down towards the belt
    if (v_col.a > 0.5 && n.z < -0.7) base = mix(base, vec3(0.85, 0.2, 0.2), 0.5);
    vec3 c = base * (0.3 + 0.7 * d) + vec3(0.15) * pow(d, 24.0);
    o_col = vec4(c, u_alpha);
}
"#;

const LINE_VS: &str = r#"
in vec3 a_pos;
in vec3 a_col;
in float a_layer;
uniform mat4 u_mvp;
uniform float u_lo;
uniform float u_hi;
out vec3 v_col;
out float v_keep;
void main() {
    v_keep = (a_layer < -0.5 || (a_layer >= u_lo - 0.5 && a_layer <= u_hi + 0.5)) ? 1.0 : 0.0;
    float top = (a_layer > u_hi - 0.5 && a_layer >= 0.0) ? 1.0 : 0.0;
    v_col = mix(a_col * 0.8, min(a_col * 1.3 + 0.1, vec3(1.0)), top);
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const LINE_FS: &str = r#"
in vec3 v_col;
in float v_keep;
out vec4 o_col;
void main() {
    if (v_keep < 0.5) discard;
    o_col = vec4(v_col, 1.0);
}
"#;

const RIBBON_VS: &str = r#"
in vec3 a_a;
in vec3 a_b;
in vec2 a_wh;
in vec3 a_col;
in float a_layer;
uniform mat4 u_mvp;
uniform vec3 u_ln;
uniform float u_lo;
uniform float u_hi;
out vec3 v_col;
out vec3 v_pos;
out vec3 v_side;
out float v_s;
out float v_q;
out float v_keep;
void main() {
    int vid = gl_VertexID;
    int q = vid / 6;
    int k = vid - q * 6;
    float t = (k == 1 || k == 2 || k == 4) ? 1.0 : 0.0;
    float s = (k == 2 || k == 4 || k == 5) ? 1.0 : -1.0;
    vec3 d = a_b - a_a;
    float dl = max(length(d), 1e-6);
    vec3 dn = d / dl;
    vec3 side = cross(dn, u_ln);
    float sl = length(side);
    side = sl > 1e-6 ? side / sl : vec3(1.0, 0.0, 0.0);
    // overlap the ends a little so corners close
    float ext = min(a_wh.x * 0.5, dl);
    vec3 p = mix(a_a - dn * ext * 0.5, a_b + dn * ext * 0.5, t);
    vec3 across = (q == 0) ? side * (a_wh.x * 0.5) : u_ln * (a_wh.y * 0.5);
    p += s * across;
    v_keep = (a_layer >= u_lo - 0.5 && a_layer <= u_hi + 0.5) ? 1.0 : 0.0;
    float top = (a_layer > u_hi - 0.5) ? 1.0 : 0.0;
    v_col = mix(a_col * 0.85, min(a_col * 1.2 + 0.06, vec3(1.0)), top);
    v_pos = p;
    v_side = side;
    v_s = s;
    v_q = float(q);
    gl_Position = u_mvp * vec4(p, 1.0);
}
"#;

const RIBBON_FS: &str = r#"
in vec3 v_col;
in vec3 v_pos;
in vec3 v_side;
in float v_s;
in float v_q;
in float v_keep;
uniform vec3 u_ln;
uniform vec3 u_eye;
out vec4 o_col;
void main() {
    if (v_keep < 0.5) discard;
    // shade as a rounded bead: the normal turns across the width/height
    float s = clamp(v_s, -1.0, 1.0);
    float c = sqrt(max(0.0, 1.0 - s * s));
    vec3 n = v_q < 0.5 ? normalize(u_ln * c + v_side * s) : normalize(v_side * c + u_ln * s);
    vec3 l = normalize(u_eye - v_pos);
    float d = abs(dot(n, l));
    o_col = vec4(v_col * (0.3 + 0.7 * d) + vec3(0.10) * pow(d, 24.0), 1.0);
}
"#;

unsafe fn compile(gl: &glow::Context, vs: &str, fs: &str) -> Result<glow::Program, String> {
    let ver = egui_glow::ShaderVersion::get(gl);
    let header = format!("{}\nprecision highp float;\n", ver.version_declaration());
    let prog = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let sh = gl.create_shader(kind)?;
        gl.shader_source(sh, &format!("{header}{src}"));
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            return Err(gl.get_shader_info_log(sh));
        }
        gl.attach_shader(prog, sh);
        shaders.push(sh);
    }
    gl.link_program(prog);
    if !gl.get_program_link_status(prog) {
        return Err(gl.get_program_info_log(prog));
    }
    for sh in shaders {
        gl.detach_shader(prog, sh);
        gl.delete_shader(sh);
    }
    Ok(prog)
}

unsafe fn upload(
    gl: &glow::Context,
    old: Option<Buffer>,
    prog: glow::Program,
    data: &[f32],
    attrs: &[(&str, i32)],
) -> Option<Buffer> {
    if let Some(b) = old {
        gl.delete_vertex_array(b.vao);
        gl.delete_buffer(b.vbo);
    }
    if data.is_empty() {
        return None;
    }
    let stride: i32 = attrs.iter().map(|a| a.1).sum();
    let vao = gl.create_vertex_array().ok()?;
    let vbo = gl.create_buffer().ok()?;
    gl.bind_vertex_array(Some(vao));
    gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
    let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 4);
    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STATIC_DRAW);
    let mut off = 0;
    for (name, n) in attrs {
        if let Some(loc) = gl.get_attrib_location(prog, name) {
            gl.enable_vertex_attrib_array(loc);
            gl.vertex_attrib_pointer_f32(loc, *n, glow::FLOAT, false, stride * 4, off * 4);
        }
        off += n;
    }
    gl.bind_vertex_array(None);
    gl.bind_buffer(glow::ARRAY_BUFFER, None);
    Some(Buffer { vao, vbo, count: data.len() as i32 / stride, instanced: false })
}

unsafe fn upload_instanced(
    gl: &glow::Context,
    old: Option<Buffer>,
    prog: glow::Program,
    data: &[f32],
    attrs: &[(&str, i32)],
) -> Option<Buffer> {
    let mut b = upload(gl, old, prog, data, attrs)?;
    gl.bind_vertex_array(Some(b.vao));
    for (name, _) in attrs {
        if let Some(loc) = gl.get_attrib_location(prog, name) {
            gl.vertex_attrib_divisor(loc, 1);
        }
    }
    gl.bind_vertex_array(None);
    b.instanced = true;
    Some(b)
}

impl Gpu {
    pub fn paint(&mut self, gl: &glow::Context, p: &DrawParams) {
        unsafe {
            if self.mesh_prog.is_none() {
                match (compile(gl, MESH_VS, MESH_FS), compile(gl, LINE_VS, LINE_FS)) {
                    (Ok(a), Ok(b)) => {
                        self.mesh_prog = Some(a);
                        self.line_prog = Some(b);
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        self.error = Some(e);
                        return;
                    }
                }
                // Solid toolpaths need instancing (OpenGL 3.3 / ES 3); fall
                // back to lines without it.
                match compile(gl, RIBBON_VS, RIBBON_FS) {
                    Ok(r) => self.ribbon_prog = Some(r),
                    Err(e) => self.ribbon_error = Some(e),
                }
            }
            let mp = self.mesh_prog.unwrap();
            let lp = self.line_prog.unwrap();
            if let Some(d) = self.pending_mesh.take() {
                self.mesh = upload(gl, self.mesh.take(), mp, &d, &[("a_pos", 3), ("a_nrm", 3), ("a_col", 4)]);
            }
            let line_attrs = [("a_pos", 3), ("a_col", 3), ("a_layer", 1)];
            if let Some((d, ribbons)) = self.pending_paths.take() {
                self.paths = match (ribbons, self.ribbon_prog) {
                    (true, Some(rp)) => upload_instanced(
                        gl,
                        self.paths.take(),
                        rp,
                        &d,
                        &[("a_a", 3), ("a_b", 3), ("a_wh", 2), ("a_col", 3), ("a_layer", 1)],
                    ),
                    _ => upload(gl, self.paths.take(), lp, &d, &line_attrs),
                };
            }
            if let Some(d) = self.pending_belt.take() {
                self.belt = upload(gl, self.belt.take(), lp, &d, &line_attrs);
            }

            gl.clear_color(0.059, 0.067, 0.082, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.depth_mask(true);

            gl.use_program(Some(lp));
            gl.uniform_matrix_4_f32_slice(gl.get_uniform_location(lp, "u_mvp").as_ref(), false, &p.mvp);
            gl.uniform_1_f32(gl.get_uniform_location(lp, "u_lo").as_ref(), p.layer_lo);
            gl.uniform_1_f32(gl.get_uniform_location(lp, "u_hi").as_ref(), p.layer_hi);
            if let Some(b) = &self.belt {
                gl.bind_vertex_array(Some(b.vao));
                gl.draw_arrays(glow::LINES, 0, b.count);
            }
            if p.show_paths {
                if let Some(b) = &self.paths {
                    if b.instanced {
                        if let Some(rp) = self.ribbon_prog {
                            gl.use_program(Some(rp));
                            let u = |n: &str| gl.get_uniform_location(rp, n);
                            gl.uniform_matrix_4_f32_slice(u("u_mvp").as_ref(), false, &p.mvp);
                            gl.uniform_1_f32(u("u_lo").as_ref(), p.layer_lo);
                            gl.uniform_1_f32(u("u_hi").as_ref(), p.layer_hi);
                            let ln = p.layer_normal;
                            gl.uniform_3_f32(u("u_ln").as_ref(), ln[0], ln[1], ln[2]);
                            gl.uniform_3_f32(u("u_eye").as_ref(), p.eye[0], p.eye[1], p.eye[2]);
                            gl.bind_vertex_array(Some(b.vao));
                            gl.draw_arrays_instanced(glow::TRIANGLES, 0, 12, b.count);
                            gl.use_program(Some(lp));
                        }
                    } else {
                        gl.bind_vertex_array(Some(b.vao));
                        gl.draw_arrays(glow::LINES, 0, b.count);
                    }
                }
            }

            if p.show_mesh {
                if let Some(b) = &self.mesh {
                    gl.use_program(Some(mp));
                    gl.uniform_matrix_4_f32_slice(gl.get_uniform_location(mp, "u_mvp").as_ref(), false, &p.mvp);
                    gl.uniform_3_f32(gl.get_uniform_location(mp, "u_eye").as_ref(), p.eye[0], p.eye[1], p.eye[2]);
                    gl.uniform_1_f32(gl.get_uniform_location(mp, "u_alpha").as_ref(), p.mesh_alpha);
                    if p.mesh_alpha < 0.999 {
                        gl.enable(glow::BLEND);
                        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                        gl.depth_mask(false);
                    }
                    gl.bind_vertex_array(Some(b.vao));
                    gl.draw_arrays(glow::TRIANGLES, 0, b.count);
                    gl.depth_mask(true);
                }
            }
            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
        }
    }
}

/// Flat-shaded triangle soup: [pos, normal, rgba] per vertex. `colour`
/// gives each triangle's colour; alpha 1 = tint it when it faces down.
pub fn mesh_vertices(m: &cr30_core::Mesh, colour: impl Fn(usize) -> [f32; 4], out: &mut Vec<f32>) {
    out.reserve(m.triangles.len() * 30);
    for (ti, t) in m.triangles.iter().enumerate() {
        let a = m.vertices[t[0] as usize];
        let b = m.vertices[t[1] as usize];
        let c = m.vertices[t[2] as usize];
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
        let n = [(n[0] / l) as f32, (n[1] / l) as f32, (n[2] / l) as f32];
        let col = colour(ti);
        for p in [a, b, c] {
            out.extend_from_slice(&[p[0] as f32, p[1] as f32, p[2] as f32, n[0], n[1], n[2], col[0], col[1], col[2], col[3]]);
        }
    }
}

/// Ray / triangle intersection (Möller–Trumbore): distance along the ray.
pub fn ray_triangle(o: [f64; 3], d: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<f64> {
    let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let p = [d[1] * e2[2] - d[2] * e2[1], d[2] * e2[0] - d[0] * e2[2], d[0] * e2[1] - d[1] * e2[0]];
    let det = e1[0] * p[0] + e1[1] * p[1] + e1[2] * p[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let tv = [o[0] - a[0], o[1] - a[1], o[2] - a[2]];
    let u = (tv[0] * p[0] + tv[1] * p[1] + tv[2] * p[2]) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = [tv[1] * e1[2] - tv[2] * e1[1], tv[2] * e1[0] - tv[0] * e1[2], tv[0] * e1[1] - tv[1] * e1[0]];
    let v = (d[0] * q[0] + d[1] * q[1] + d[2] * q[2]) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = (e2[0] * q[0] + e2[1] * q[1] + e2[2] * q[2]) * inv;
    (t > 1e-6).then_some(t)
}

/// Belt surface grid plus the 45° nozzle plane outline.
pub fn belt_vertices(width: f64, length: f64, gantry_h: f64, angle_deg: f64) -> Vec<f32> {
    let mut v = Vec::new();
    let mut line = |a: [f64; 3], b: [f64; 3], c: [f32; 3]| {
        for p in [a, b] {
            v.extend_from_slice(&[p[0] as f32, p[1] as f32, p[2] as f32, c[0], c[1], c[2], -1.0]);
        }
    };
    let g = [0.16, 0.18, 0.21];
    let y0 = -30.0;
    let y1 = length.max(250.0);
    let mut x = 0.0;
    while x <= width + 1e-6 {
        line([x, y0, 0.0], [x, y1, 0.0], g);
        x += 10.0;
    }
    let mut y = (y0 / 10.0).ceil() * 10.0;
    while y <= y1 {
        line([0.0, y, 0.0], [width, y, 0.0], g);
        y += 10.0;
    }
    // belt edges
    let e = [0.36, 0.39, 0.45];
    line([0.0, y0, 0.0], [0.0, y1, 0.0], e);
    line([width, y0, 0.0], [width, y1, 0.0], e);
    // gantry plane at the start of the print (layers are parallel to it)
    let a = angle_deg.to_radians();
    let top = [-gantry_h * a.cos() / a.sin(), gantry_h];
    let c = [0.30, 0.61, 1.0];
    line([0.0, 0.0, 0.0], [0.0, top[0], top[1]], c);
    line([width, 0.0, 0.0], [width, top[0], top[1]], c);
    line([0.0, top[0], top[1]], [width, top[0], top[1]], c);
    line([0.0, 0.0, 0.0], [width, 0.0, 0.0], c);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_hits_triangle() {
        let t = ray_triangle([0.2, 0.2, 5.0], [0.0, 0.0, -1.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!((t.unwrap() - 5.0).abs() < 1e-9);
        assert!(ray_triangle([2.0, 2.0, 5.0], [0.0, 0.0, -1.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());
    }

    #[test]
    fn centre_ray_points_at_target() {
        let c = Camera::default();
        let (o, d) = c.ray([0.0, 0.0], 1.5);
        let to = norm(sub(c.target, o));
        assert!(dot(d, to) > 0.9999);
    }
}
