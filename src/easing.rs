//! The curves from easings.net, by name ("out-expo", "in-out-back", "linear"): the scroll
//! glide, the text cursor and the UI's animations take one of these. `t` goes from 0 to 1;
//! back and elastic overshoot past 1 on the way, as they do there.

/// Every curve, in the order the pickers list them: (name, label).
pub const ALL: [(&str, &str); 31] = [
    ("linear", "Linear"),
    ("in-sine", "In sine"),
    ("out-sine", "Out sine"),
    ("in-out-sine", "In-out sine"),
    ("in-quad", "In quad"),
    ("out-quad", "Out quad"),
    ("in-out-quad", "In-out quad"),
    ("in-cubic", "In cubic"),
    ("out-cubic", "Out cubic"),
    ("in-out-cubic", "In-out cubic"),
    ("in-quart", "In quart"),
    ("out-quart", "Out quart"),
    ("in-out-quart", "In-out quart"),
    ("in-quint", "In quint"),
    ("out-quint", "Out quint"),
    ("in-out-quint", "In-out quint"),
    ("in-expo", "In expo"),
    ("out-expo", "Out expo"),
    ("in-out-expo", "In-out expo"),
    ("in-circ", "In circ"),
    ("out-circ", "Out circ"),
    ("in-out-circ", "In-out circ"),
    ("in-back", "In back"),
    ("out-back", "Out back"),
    ("in-out-back", "In-out back"),
    ("in-elastic", "In elastic"),
    ("out-elastic", "Out elastic"),
    ("in-out-elastic", "In-out elastic"),
    ("in-bounce", "In bounce"),
    ("out-bounce", "Out bounce"),
    ("in-out-bounce", "In-out bounce"),
];

/// A name as saved before the list grew: the old short names were all ease-out curves.
pub fn normalize(name: &str) -> String {
    match name {
        "expo" | "quart" | "cubic" | "sine" | "quad" | "quint" | "circ" => format!("out-{name}"),
        n if ALL.iter().any(|(k, _)| *k == n) => n.to_string(),
        _ => "out-expo".to_string(),
    }
}

/// A curve's label for the pickers ("Out expo").
pub fn label(name: &str) -> String {
    let n = normalize(name);
    ALL.iter().find(|(k, _)| *k == n).map(|(_, l)| l.to_string()).unwrap_or(n)
}

/// How far along the curve is at `t` (0 to 1, clamped): 0 at the start, 1 at the end.
pub fn ease(name: &str, t: f32) -> f32 {
    use std::f32::consts::PI;
    let x = t.clamp(0.0, 1.0);
    let (kind, fam) = match name.strip_prefix("in-out-") {
        Some(f) => ("in-out", f),
        None => match name.strip_prefix("in-") {
            Some(f) => ("in", f),
            None => match name.strip_prefix("out-") {
                Some(f) => ("out", f),
                // the old short names: ease-out
                None => ("out", name),
            },
        },
    };
    // the "in" form of each family; out and in-out are made from it
    let ein = |x: f32| -> f32 {
        match fam {
            "sine" => 1.0 - (x * PI / 2.0).cos(),
            "quad" => x * x,
            "cubic" => x * x * x,
            "quart" => x * x * x * x,
            "quint" => x * x * x * x * x,
            "expo" => {
                if x <= 0.0 {
                    0.0
                } else {
                    2f32.powf(10.0 * x - 10.0)
                }
            }
            "circ" => 1.0 - (1.0 - x * x).max(0.0).sqrt(),
            "back" => {
                let c1 = 1.70158;
                let c3 = c1 + 1.0;
                c3 * x * x * x - c1 * x * x
            }
            "elastic" => {
                if x <= 0.0 || x >= 1.0 {
                    x
                } else {
                    let c4 = 2.0 * PI / 3.0;
                    -(2f32.powf(10.0 * x - 10.0)) * ((x * 10.0 - 10.75) * c4).sin()
                }
            }
            "bounce" => 1.0 - bounce_out(1.0 - x),
            _ => x,
        }
    };
    if name == "linear" {
        return x;
    }
    let y = match kind {
        "in" => ein(x),
        "out" => 1.0 - ein(1.0 - x),
        _ => {
            if x < 0.5 {
                ein(2.0 * x) / 2.0
            } else {
                1.0 - ein(2.0 - 2.0 * x) / 2.0
            }
        }
    };
    // land exactly
    if x >= 1.0 { 1.0 } else if x <= 0.0 { 0.0 } else { y }
}

fn bounce_out(x: f32) -> f32 {
    let (n1, d1) = (7.5625, 2.75);
    if x < 1.0 / d1 {
        n1 * x * x
    } else if x < 2.0 / d1 {
        let x = x - 1.5 / d1;
        n1 * x * x + 0.75
    } else if x < 2.5 / d1 {
        let x = x - 2.25 / d1;
        n1 * x * x + 0.9375
    } else {
        let x = x - 2.625 / d1;
        n1 * x * x + 0.984375
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_starts_at_0_and_lands_on_1() {
        for (n, _) in ALL {
            assert_eq!(ease(n, 0.0), 0.0, "{n}");
            assert_eq!(ease(n, 1.0), 1.0, "{n}");
            let mid = ease(n, 0.5);
            assert!(mid.is_finite() && (-0.5..=1.5).contains(&mid), "{n}: {mid}");
        }
    }

    #[test]
    fn known_values() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(close(ease("out-quad", 0.5), 0.75));
        assert!(close(ease("in-quad", 0.5), 0.25));
        assert!(close(ease("in-out-cubic", 0.25), 0.0625));
        assert!(close(ease("out-expo", 0.1), 1.0 - 2f32.powf(-1.0)));
        assert!(close(ease("out-bounce", 1.0 / 2.75), 1.0));
        // back pulls under 0 first, elastic swings over 1
        assert!(ease("in-back", 0.3) < 0.0);
        assert!(ease("out-elastic", 0.2) > 1.0);
        // the short names saved before are ease-out
        assert!(close(ease("expo", 0.3), ease("out-expo", 0.3)));
        assert_eq!(normalize("quart"), "out-quart");
        assert_eq!(normalize("in-out-sine"), "in-out-sine");
        assert_eq!(normalize("nonsense"), "out-expo");
    }
}
