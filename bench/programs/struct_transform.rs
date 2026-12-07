#[derive(Clone, Copy)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

#[inline(never)]
fn step(p: Vec3, dt: f64) -> Vec3 {
    Vec3 {
        x: p.x * 0.999999 + p.y * dt,
        y: p.y * 0.999999 + p.z * dt,
        z: p.z * 0.999999 - p.x * dt,
    }
}

fn main() {
    let mut p = Vec3 {
        x: 1.0,
        y: 0.5,
        z: -0.25,
    };
    for _ in 0..50_000_000 {
        p = step(p, 0.0000001);
    }
    let mag = p.x * p.x + p.y * p.y + p.z * p.z;
    println!("{mag:.6}");
}
