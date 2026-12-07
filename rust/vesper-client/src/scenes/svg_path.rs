//! The SVG path `d` grammar (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`,
//! `Z/z`) as absolute drawing commands, elliptical arcs already converted to cubic Béziers
//! (W3C SVG 1.1 F.6.5 / F.6.6).
//!
//! One call parses a whole `d` string. The shells build their native path from the commands once
//! and cache it by source string; nothing here runs per frame.

use crate::scenes::character::swift_double;

/// One absolute drawing command, in the order the shell's path builder receives them.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ScPathCommand {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    QuadTo {
        cx: f64,
        cy: f64,
        x: f64,
        y: f64,
    },
    CubicTo {
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x: f64,
        y: f64,
    },
    Close,
}

/// Parses an SVG `d` string into drawing commands. Malformed input stops the parse where it
/// breaks and keeps what came before, as browsers do.
#[uniffi::export]
pub fn parse_svg_path(d: String) -> Vec<ScPathCommand> {
    parse(&d)
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Pt {
    x: f64,
    y: f64,
}

impl Pt {
    fn new(x: f64, y: f64) -> Self {
        Pt { x, y }
    }
}

pub(crate) fn parse(d: &str) -> Vec<ScPathCommand> {
    let mut out = Vec::new();
    let mut sc = Scanner {
        bytes: d.as_bytes(),
        index: 0,
    };
    let mut current = Pt::default();
    let mut subpath_start = Pt::default();
    let mut last_cubic_cp: Option<Pt> = None;
    let mut last_quad_cp: Option<Pt> = None;
    let mut prev_command: Option<u8> = None;
    let mut command: Option<u8> = None;

    let move_to =
        |out: &mut Vec<ScPathCommand>, p: Pt| out.push(ScPathCommand::MoveTo { x: p.x, y: p.y });
    let line_to =
        |out: &mut Vec<ScPathCommand>, p: Pt| out.push(ScPathCommand::LineTo { x: p.x, y: p.y });
    let cubic_to = |out: &mut Vec<ScPathCommand>, c1: Pt, c2: Pt, p: Pt| {
        out.push(ScPathCommand::CubicTo {
            c1x: c1.x,
            c1y: c1.y,
            c2x: c2.x,
            c2y: c2.y,
            x: p.x,
            y: p.y,
        })
    };
    let quad_to = |out: &mut Vec<ScPathCommand>, c: Pt, p: Pt| {
        out.push(ScPathCommand::QuadTo {
            cx: c.x,
            cy: c.y,
            x: p.x,
            y: p.y,
        })
    };

    loop {
        sc.skip_separators();
        if let Some(cmd) = sc.peek_command() {
            sc.index += 1;
            command = Some(cmd);
        } else if let (Some(cur), true) = (command, sc.has_number_start()) {
            // Repeated implicit coordinates; `M`/`m` turn into `L`/`l`.
            if cur == b'M' {
                command = Some(b'L');
            } else if cur == b'm' {
                command = Some(b'l');
            }
        } else {
            break;
        }

        let Some(active) = command else { break };
        let rel = active.is_ascii_lowercase();
        let at = |cur: Pt, x: f64, y: f64| {
            if rel {
                Pt::new(cur.x + x, cur.y + y)
            } else {
                Pt::new(x, y)
            }
        };

        match active {
            b'M' | b'm' => {
                let Some([x, y]) = sc.numbers::<2>() else {
                    command = None;
                    continue;
                };
                let pt = at(current, x, y);
                move_to(&mut out, pt);
                current = pt;
                subpath_start = pt;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'L' | b'l' => {
                let Some([x, y]) = sc.numbers::<2>() else {
                    command = None;
                    continue;
                };
                let pt = at(current, x, y);
                line_to(&mut out, pt);
                current = pt;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'H' | b'h' => {
                let Some([x]) = sc.numbers::<1>() else {
                    command = None;
                    continue;
                };
                let pt = Pt::new(if rel { current.x + x } else { x }, current.y);
                line_to(&mut out, pt);
                current = pt;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'V' | b'v' => {
                let Some([y]) = sc.numbers::<1>() else {
                    command = None;
                    continue;
                };
                let pt = Pt::new(current.x, if rel { current.y + y } else { y });
                line_to(&mut out, pt);
                current = pt;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'C' | b'c' => {
                let Some([x1, y1, x2, y2, x, y]) = sc.numbers::<6>() else {
                    command = None;
                    continue;
                };
                let cp1 = at(current, x1, y1);
                let cp2 = at(current, x2, y2);
                let end = at(current, x, y);
                cubic_to(&mut out, cp1, cp2, end);
                current = end;
                last_cubic_cp = Some(cp2);
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'S' | b's' => {
                let Some([x2, y2, x, y]) = sc.numbers::<4>() else {
                    command = None;
                    continue;
                };
                let cp1 = match (prev_command, last_cubic_cp) {
                    (Some(p), Some(last)) if b"CcSs".contains(&p) => {
                        Pt::new(2.0 * current.x - last.x, 2.0 * current.y - last.y)
                    }
                    _ => current,
                };
                let cp2 = at(current, x2, y2);
                let end = at(current, x, y);
                cubic_to(&mut out, cp1, cp2, end);
                current = end;
                last_cubic_cp = Some(cp2);
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'Q' | b'q' => {
                let Some([x1, y1, x, y]) = sc.numbers::<4>() else {
                    command = None;
                    continue;
                };
                let cp = at(current, x1, y1);
                let end = at(current, x, y);
                quad_to(&mut out, cp, end);
                current = end;
                last_quad_cp = Some(cp);
                last_cubic_cp = None;
                prev_command = Some(active);
            }
            b'T' | b't' => {
                let Some([x, y]) = sc.numbers::<2>() else {
                    command = None;
                    continue;
                };
                let cp = match (prev_command, last_quad_cp) {
                    (Some(p), Some(last)) if b"QqTt".contains(&p) => {
                        Pt::new(2.0 * current.x - last.x, 2.0 * current.y - last.y)
                    }
                    _ => current,
                };
                let end = at(current, x, y);
                quad_to(&mut out, cp, end);
                current = end;
                last_quad_cp = Some(cp);
                last_cubic_cp = None;
                prev_command = Some(active);
            }
            b'A' | b'a' => {
                let Some(args) = sc.arc_args() else {
                    command = None;
                    continue;
                };
                let end = at(current, args.x, args.y);
                append_arc(&mut out, current, end, &args);
                current = end;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
            }
            b'Z' | b'z' => {
                out.push(ScPathCommand::Close);
                current = subpath_start;
                last_cubic_cp = None;
                last_quad_cp = None;
                prev_command = Some(active);
                command = None;
            }
            _ => command = None,
        }
    }
    out
}

struct ArcArgs {
    rx: f64,
    ry: f64,
    rotation: f64,
    large_arc: bool,
    sweep: bool,
    x: f64,
    y: f64,
}

fn append_arc(out: &mut Vec<ScPathCommand>, p0: Pt, p1: Pt, a: &ArcArgs) {
    if (p0.x - p1.x).abs() < 1e-9 && (p0.y - p1.y).abs() < 1e-9 {
        return;
    }
    let mut rxd = a.rx.abs();
    let mut ryd = a.ry.abs();
    if rxd < 1e-9 || ryd < 1e-9 {
        out.push(ScPathCommand::LineTo { x: p1.x, y: p1.y });
        return;
    }

    let phi = a.rotation * std::f64::consts::PI / 180.0;
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();

    let dx2 = (p0.x - p1.x) * 0.5;
    let dy2 = (p0.y - p1.y) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let lambda = (x1p * x1p) / (rxd * rxd) + (y1p * y1p) / (ryd * ryd);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rxd *= scale;
        ryd *= scale;
    }

    let rx2 = rxd * rxd;
    let ry2 = ryd * ryd;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = rx2 * y1p2 + ry2 * x1p2;
    let factor = (if den > 0.0 { (num / den).sqrt() } else { 0.0 })
        * (if a.large_arc == a.sweep { -1.0 } else { 1.0 });
    let cxp = factor * (rxd * y1p / ryd);
    let cyp = factor * (-ryd * x1p / rxd);

    let cx = cos_phi * cxp - sin_phi * cyp + (p0.x + p1.x) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (p0.y + p1.y) * 0.5;

    fn vector_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
        // Swift's min/max argument order, so a NaN resolves the way it did there.
        let cos_val = if len > 0.0 {
            swift_min(1.0, swift_max(-1.0, dot / len))
        } else {
            1.0
        };
        let sign = if ux * vy - uy * vx < 0.0 { -1.0 } else { 1.0 };
        sign * cos_val.acos()
    }

    let ux = (x1p - cxp) / rxd;
    let uy = (y1p - cyp) / ryd;
    let vx = (-x1p - cxp) / rxd;
    let vy = (-y1p - cyp) / ryd;

    let theta1 = vector_angle(1.0, 0.0, ux, uy);
    let mut d_theta = vector_angle(ux, uy, vx, vy);
    if !a.sweep && d_theta > 0.0 {
        d_theta -= 2.0 * std::f64::consts::PI;
    }
    if a.sweep && d_theta < 0.0 {
        d_theta += 2.0 * std::f64::consts::PI;
    }

    let segments = ((d_theta.abs() / (std::f64::consts::PI * 0.5)).ceil() as i64).max(1);
    let delta = d_theta / segments as f64;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_point = |x: f64, y: f64| {
        Pt::new(
            cx + cos_phi * rxd * x - sin_phi * ryd * y,
            cy + sin_phi * rxd * x + cos_phi * ryd * y,
        )
    };

    for i in 0..segments {
        let t1 = theta1 + i as f64 * delta;
        let t2 = t1 + delta;
        let (x1, y1) = (t1.cos(), t1.sin());
        let (x2, y2) = (t2.cos(), t2.sin());
        let cp1 = map_point(x1 - alpha * y1, y1 + alpha * x1);
        let cp2 = map_point(x2 + alpha * y2, y2 - alpha * x2);
        let end = if i == segments - 1 {
            p1
        } else {
            map_point(x2, y2)
        };
        out.push(ScPathCommand::CubicTo {
            c1x: cp1.x,
            c1y: cp1.y,
            c2x: cp2.x,
            c2y: cp2.y,
            x: end.x,
            y: end.y,
        });
    }
}

/// Swift's `min(x, y)`: `y < x ? y : x`.
fn swift_min(x: f64, y: f64) -> f64 {
    if y < x { y } else { x }
}

/// Swift's `max(x, y)`: `y >= x ? y : x`.
fn swift_max(x: f64, y: f64) -> f64 {
    if y >= x { y } else { x }
}

// MARK: compact `d` token scanner

struct Scanner<'a> {
    bytes: &'a [u8],
    index: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Some(b',' | b' ' | b'\t' | b'\n' | b'\r')) {
            self.index += 1;
        }
    }

    fn peek_command(&self) -> Option<u8> {
        self.peek().filter(|b| b"MmLlHhVvCcSsQqTtAaZz".contains(b))
    }

    fn has_number_start(&self) -> bool {
        matches!(self.peek(), Some(b'0'..=b'9' | b'+' | b'-' | b'.'))
    }

    /// `N` numbers in a row, or None (having consumed the ones that parsed, as the Swift did).
    fn numbers<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut out = [0.0; N];
        for slot in out.iter_mut() {
            *slot = self.read_number()?;
        }
        Some(out)
    }

    fn arc_args(&mut self) -> Option<ArcArgs> {
        let [rx, ry, rotation] = self.numbers::<3>()?;
        let large_arc = self.read_flag()?;
        let sweep = self.read_flag()?;
        let [x, y] = self.numbers::<2>()?;
        Some(ArcArgs {
            rx,
            ry,
            rotation,
            large_arc,
            sweep,
            x,
            y,
        })
    }

    fn read_flag(&mut self) -> Option<bool> {
        self.skip_separators();
        match self.peek()? {
            b'0' => {
                self.index += 1;
                Some(false)
            }
            b'1' => {
                self.index += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn read_number(&mut self) -> Option<f64> {
        self.skip_separators();
        self.peek()?;
        let start = self.index;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.index += 1;
        }
        let mut saw_digit = false;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            saw_digit = true;
            self.index += 1;
        }
        if self.peek() == Some(b'.') {
            self.index += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                saw_digit = true;
                self.index += 1;
            }
        }
        if !saw_digit {
            self.index = start;
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exp_start = self.index;
            self.index += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.index += 1;
            }
            let mut exp_digits = false;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                exp_digits = true;
                self.index += 1;
            }
            if !exp_digits {
                self.index = exp_start;
            }
        }
        // The token is ASCII, so this slice is valid UTF-8.
        let token = std::str::from_utf8(&self.bytes[start..self.index]).ok();
        match token.and_then(swift_double) {
            Some(v) => Some(v),
            None => {
                self.index = start;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUT_SAMPLES: usize = 32;

    /// Arc length the way the Mac app's trimmer measures it (32-sample LUT per curve).
    fn total_length(cmds: &[ScPathCommand]) -> f64 {
        let mut total = 0.0;
        let mut cur = Pt::default();
        let mut start = Pt::default();
        let hyp = |a: Pt, b: Pt| (b.x - a.x).hypot(b.y - a.y);
        for c in cmds {
            match *c {
                ScPathCommand::MoveTo { x, y } => {
                    cur = Pt::new(x, y);
                    start = cur;
                }
                ScPathCommand::LineTo { x, y } => {
                    let p = Pt::new(x, y);
                    total += hyp(cur, p);
                    cur = p;
                }
                ScPathCommand::QuadTo { cx, cy, x, y } => {
                    let (c1, p) = (Pt::new(cx, cy), Pt::new(x, y));
                    let mut prev = cur;
                    for i in 1..=LUT_SAMPLES {
                        let t = i as f64 / LUT_SAMPLES as f64;
                        let inv = 1.0 - t;
                        let q = Pt::new(
                            inv * inv * cur.x + 2.0 * inv * t * c1.x + t * t * p.x,
                            inv * inv * cur.y + 2.0 * inv * t * c1.y + t * t * p.y,
                        );
                        total += hyp(prev, q);
                        prev = q;
                    }
                    cur = p;
                }
                ScPathCommand::CubicTo {
                    c1x,
                    c1y,
                    c2x,
                    c2y,
                    x,
                    y,
                } => {
                    let (c1, c2, p) = (Pt::new(c1x, c1y), Pt::new(c2x, c2y), Pt::new(x, y));
                    let mut prev = cur;
                    for i in 1..=LUT_SAMPLES {
                        let t = i as f64 / LUT_SAMPLES as f64;
                        let inv = 1.0 - t;
                        let q = Pt::new(
                            inv * inv * inv * cur.x
                                + 3.0 * inv * inv * t * c1.x
                                + 3.0 * inv * t * t * c2.x
                                + t * t * t * p.x,
                            inv * inv * inv * cur.y
                                + 3.0 * inv * inv * t * c1.y
                                + 3.0 * inv * t * t * c2.y
                                + t * t * t * p.y,
                        );
                        total += hyp(prev, q);
                        prev = q;
                    }
                    cur = p;
                }
                ScPathCommand::Close => {
                    total += hyp(cur, start);
                    cur = start;
                }
            }
        }
        total
    }

    /// The exact bounding box of the curves (`CGPath.boundingBoxOfPath`), approximated by dense
    /// sampling, which is plenty for a 0.2 tolerance.
    fn bounding_box(cmds: &[ScPathCommand]) -> (f64, f64, f64, f64) {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        let mut add = |p: Pt| {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        };
        let mut cur = Pt::default();
        for c in cmds {
            match *c {
                ScPathCommand::MoveTo { x, y } | ScPathCommand::LineTo { x, y } => {
                    cur = Pt::new(x, y);
                    add(cur);
                }
                ScPathCommand::CubicTo {
                    c1x,
                    c1y,
                    c2x,
                    c2y,
                    x,
                    y,
                } => {
                    for i in 0..=1000 {
                        let t = i as f64 / 1000.0;
                        let inv = 1.0 - t;
                        add(Pt::new(
                            inv.powi(3) * cur.x
                                + 3.0 * inv * inv * t * c1x
                                + 3.0 * inv * t * t * c2x
                                + t.powi(3) * x,
                            inv.powi(3) * cur.y
                                + 3.0 * inv * inv * t * c1y
                                + 3.0 * inv * t * t * c2y
                                + t.powi(3) * y,
                        ));
                    }
                    cur = Pt::new(x, y);
                }
                ScPathCommand::QuadTo { x, y, .. } => {
                    cur = Pt::new(x, y);
                    add(cur);
                }
                ScPathCommand::Close => {}
            }
        }
        (min_x, min_y, max_x, max_y)
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn supports_all_commands() {
        let cmds = parse("M0 0 L10 0 H20 V10 C20 20 30 20 30 10 S40 0 40 10 Q45 20 50 10 T60 10 Z");
        assert_eq!(cmds.len(), 9);
        assert!(total_length(&cmds) > 60.0);
        assert_eq!(cmds[0], ScPathCommand::MoveTo { x: 0.0, y: 0.0 });
        assert_eq!(cmds[2], ScPathCommand::LineTo { x: 20.0, y: 0.0 });
        assert_eq!(cmds[3], ScPathCommand::LineTo { x: 20.0, y: 10.0 });
        // S reflects the previous cubic's second control point (30,20) about (30,10).
        assert_eq!(
            cmds[5],
            ScPathCommand::CubicTo {
                c1x: 30.0,
                c1y: 0.0,
                c2x: 40.0,
                c2y: 0.0,
                x: 40.0,
                y: 10.0
            }
        );
        // T reflects the quad's control point (45,20) about (50,10).
        assert_eq!(
            cmds[7],
            ScPathCommand::QuadTo {
                cx: 55.0,
                cy: 0.0,
                x: 60.0,
                y: 10.0
            }
        );
        assert_eq!(cmds[8], ScPathCommand::Close);
    }

    #[test]
    fn compact_arc_flags() {
        let circle = parse("M66 13a8 8 0 1 1-.01 0");
        let (min_x, min_y, max_x, max_y) = bounding_box(&circle);
        assert!(close(min_x, 58.0, 0.2), "{min_x}");
        assert!(close(max_x, 74.0, 0.2), "{max_x}");
        assert!(close(min_y, 13.0, 0.2), "{min_y}");
        assert!(close(max_y, 29.0, 0.2), "{max_y}");

        let cloud = parse("M92 28a8 8 0 0 1 0-16 11 11 0 0 1 21-2 9 9 0 0 1 3 18z");
        assert!(!cloud.is_empty());
        assert!(total_length(&cloud) > 60.0);
    }

    #[test]
    fn multiple_subpaths_and_implicit_lines() {
        let multi = parse("M64 23H82M64 33H82");
        assert!(close(total_length(&multi), 36.0, 1e-4));
        assert_eq!(
            parse("m1 1 2 2 3 3"),
            vec![
                ScPathCommand::MoveTo { x: 1.0, y: 1.0 },
                ScPathCommand::LineTo { x: 3.0, y: 3.0 },
                ScPathCommand::LineTo { x: 6.0, y: 6.0 },
            ]
        );
    }

    #[test]
    fn numbers_signs_exponents_and_bad_tokens() {
        // ".5" starts an implicit lineto that lacks its y, so it's dropped; L starts afresh.
        assert_eq!(
            parse("M1e1-2.5.5L+3,4e+0"),
            vec![
                ScPathCommand::MoveTo { x: 10.0, y: -2.5 },
                ScPathCommand::LineTo { x: 3.0, y: 4.0 },
            ]
        );
        // An exponent without digits is left for the next token, which isn't a command.
        assert_eq!(parse("M1e 2"), vec![]);
        // A number Swift's Double() rejects (overflow) stops the parse.
        assert_eq!(
            parse("M1 2 L1e999 3"),
            vec![ScPathCommand::MoveTo { x: 1.0, y: 2.0 }]
        );
        // Unknown letters stop it too; Z resets to the subpath start.
        assert_eq!(
            parse("M1 2 L3 4 Z X 5 6"),
            vec![
                ScPathCommand::MoveTo { x: 1.0, y: 2.0 },
                ScPathCommand::LineTo { x: 3.0, y: 4.0 },
                ScPathCommand::Close,
            ]
        );
        assert_eq!(parse(""), vec![]);
    }

    #[test]
    fn degenerate_arcs() {
        // Same endpoint: nothing. Zero radius: a line.
        assert_eq!(
            parse("M1 1 A5 5 0 0 1 1 1"),
            vec![ScPathCommand::MoveTo { x: 1.0, y: 1.0 }]
        );
        assert_eq!(
            parse("M1 1 A0 5 0 0 1 4 5"),
            vec![
                ScPathCommand::MoveTo { x: 1.0, y: 1.0 },
                ScPathCommand::LineTo { x: 4.0, y: 5.0 },
            ]
        );
        // A bad flag drops the arc.
        assert_eq!(
            parse("M1 1 A5 5 0 2 1 4 5"),
            vec![ScPathCommand::MoveTo { x: 1.0, y: 1.0 }]
        );
    }
}
