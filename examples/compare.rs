use std::hint::black_box;
use std::time::Instant;

use prebind_util::{basenames_json, path::basenames};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    paths: Vec<String>,
}

#[derive(Serialize)]
struct Output {
    names: Vec<Option<String>>,
}

fn via_serde(input: &str) -> String {
    let request: Input = serde_json::from_str(input).unwrap();
    serde_json::to_string(&Output {
        names: basenames(&request.paths),
    })
    .unwrap()
}

fn timed<T>(iterations: usize, mut call: impl FnMut() -> T) -> u128 {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(call());
    }
    start.elapsed().as_nanos()
}

fn main() {
    println!("runtime,size,mode,round,calls,ns");
    for size in [1, 16, 256] {
        let paths: Vec<_> = (0..size)
            .map(|i| format!("work/data/{i}/file-{i}.txt"))
            .collect();
        let input = serde_json::json!({ "paths": paths }).to_string();
        let expected = basenames(&paths);
        let output = via_serde(&input);
        assert_eq!(basenames_json(&input).unwrap(), output);
        let names: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(names["names"], serde_json::json!(expected));
        let calls = 24000 / size;
        for round in 0..=24 {
            for step in 0..3 {
                let mode = ["typed", "jzon", "serde_json"][(round + step) % 3];
                let ns = match mode {
                    "typed" => timed(calls, || basenames(black_box(&paths))),
                    "jzon" => timed(calls, || basenames_json(black_box(&input)).unwrap()),
                    _ => timed(calls, || via_serde(black_box(&input))),
                };
                if round > 0 {
                    println!("rust,{size},{mode},{round},{calls},{ns}");
                }
            }
        }
    }
}
