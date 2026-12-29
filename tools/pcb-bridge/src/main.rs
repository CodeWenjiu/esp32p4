//! Resolve mechanical constraints once, in mm, before either editor sees the board.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, fs, io};

type Point = [f64; 2];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    origin: Point,
    outline: Rect,
    cutout: Rect,
    mount: Mount,
    sockets: Sockets,
    lines: Vec<[Point; 2]>,
    texts: Vec<Text>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mount {
    center: Point,
    spacing: Point,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sockets {
    center: Point,
    spacing: f64,
    angle: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Text {
    at: Point,
    text: String,
    size: f64,
    #[serde(default)]
    angle: f64,
}

impl Rect {
    // Signed distance to a rounded rectangle: negative inside, positive outside.
    fn distance(&self, [x, y]: Point) -> f64 {
        let dx = (x - self.x - self.width / 2.).abs() - self.width / 2. + self.radius;
        let dy = (y - self.y - self.height / 2.).abs() - self.height / 2. + self.radius;
        dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - self.radius
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            [self.x, self.y, self.width, self.height, self.radius]
                .into_iter()
                .all(f64::is_finite)
                && self.radius > 0.
                && self.radius * 2. < self.width.min(self.height),
            "invalid rounded rectangle dimensions or radius"
        );
        Ok(())
    }
}

fn plan(layout: Layout) -> Result<Value> {
    let Layout {
        origin,
        outline,
        cutout,
        mount,
        sockets,
        lines,
        texts,
    } = layout;
    outline.validate().context("outline")?;
    cutout.validate().context("cutout")?;
    ensure!(
        origin.into_iter().all(f64::is_finite) && outline.x == 0. && outline.y == 0.,
        "invalid origin"
    );
    for x in [cutout.x, cutout.x + cutout.width] {
        for y in [cutout.y, cutout.y + cutout.height] {
            ensure!(outline.distance([x, y]) < 0., "cutout reaches board edge");
        }
    }
    let inside = |p: Point, clearance: f64| {
        p.into_iter().all(f64::is_finite)
            && outline.distance(p) < -clearance
            && cutout.distance(p) > clearance
    };
    let [dx, dy] = mount.spacing.map(|v| v / 2.);
    let [x, y] = mount.center;
    ensure!(dx > 0. && dy > 0., "invalid mounting pitch");
    let mut placements = Vec::new();
    for (name, at) in [
        ("H1", [x - dx, y - dy]),
        ("H2", [x + dx, y - dy]),
        ("H3", [x + dx, y + dy]),
        ("H4", [x - dx, y + dy]),
    ] {
        ensure!(inside(at, 1.35), "{name} intersects a board edge or cutout");
        placements.push(json!({"ref": name, "at": at, "angle": 0}));
    }
    ensure!(
        sockets.spacing > 0. && sockets.angle.is_finite(),
        "invalid socket spacing or rotation"
    );
    let (sin, cos) = sockets.angle.to_radians().sin_cos();
    let [x, y] = sockets.center;
    for (name, sign) in [("J1", -1.), ("J2", 1.)] {
        let offset = sign * sockets.spacing / 2.;
        let at = [x + offset * cos, y - offset * sin];
        ensure!(inside(at, 0.), "{name} center outside board");
        placements.push(json!({"ref": name, "at": at, "angle": sockets.angle}));
    }
    let mut strokes = Vec::new();
    for [start, end] in lines {
        ensure!(
            start != end && inside(start, 0.1) && inside(end, 0.1),
            "invalid silk line"
        );
        strokes.push(json!({"start": start, "end": end, "width": 0.2}));
    }
    for t in &texts {
        ensure!(
            inside(t.at, 0.)
                && t.size.is_finite()
                && t.size > 0.
                && t.angle.is_finite()
                && !t.text.trim().is_empty(),
            "invalid silk text: {}",
            t.text
        );
    }
    Ok(
        json!({"origin":origin, "outline":outline, "cutout":cutout, "placements":placements, "lines":strokes, "texts":texts}),
    )
}

fn main() -> Result<()> {
    let path = env::args_os()
        .nth(1)
        .context("usage: pcb-bridge <layout.toml>")?;
    let layout = toml::from_str(&fs::read_to_string(path)?)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &plan(layout)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Layout {
        toml::from_str(include_str!("../../../hardware/layout.toml")).unwrap()
    }

    #[test]
    fn rotating_the_pair_also_rotates_its_baseline() {
        let mut layout = example();
        layout.sockets.angle = 90.;
        let [x, y] = layout.sockets.center;
        let half = layout.sockets.spacing / 2.;
        let p = plan(layout).unwrap();
        assert_eq!(p["placements"][4]["at"], json!([x, y + half]));
        assert_eq!(p["placements"][5]["at"], json!([x, y - half]));
    }

    #[test]
    fn rejects_bad_mechanics_before_drawing() {
        let mut layout = example();
        layout.mount.center = [0., 0.];
        assert!(plan(layout).is_err());
        let mut layout = example();
        layout.cutout.radius = f64::NAN;
        assert!(plan(layout).is_err());
        let mut layout = example();
        layout.cutout.x = 0.;
        assert!(plan(layout).is_err());
    }
}
