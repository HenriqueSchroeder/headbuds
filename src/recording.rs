//! Real recordings from the buds, as `[seconds, w, x, y, z]` lines with components times 10000.

use crate::pose::Quat;

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub t: f64,
    pub q: Quat,
}

pub fn load(name: &str) -> Vec<Sample> {
    let path = format!("{}/tests/fixtures/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let [t, w, x, y, z]: [f64; 5] = serde_json::from_str(line).unwrap();
            let q = Quat::new(w / 1e4, x / 1e4, y / 1e4, z / 1e4).unwrap();
            Sample { t, q }
        })
        .collect()
}

pub fn between(samples: &[Sample], from: f64, to: f64) -> impl Iterator<Item = Sample> {
    samples.iter().copied().filter(move |s| (from..=to).contains(&s.t))
}

pub fn at(samples: &[Sample], t: f64) -> Quat {
    samples.iter().find(|s| s.t >= t).unwrap().q
}
