use serde_json::{json, Value};
use snapx_app::{
    protocol::SearchScope,
    quick::name_search::{exact_basename, Index},
};
use std::{fs, time::Instant};
fn rss_kb() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse().ok())
        })
        .unwrap_or(0)
}
fn main() {
    let root_dir = std::env::var("SNAPX_COMPARISON_DIR")
        .expect("set SNAPX_COMPARISON_DIR to the work directory");
    let root =
        std::env::var("SNAPX_NAME_ROOT").unwrap_or_else(|_| format!("{root_dir}/name-corpus"));
    let cases_path =
        std::env::var("SNAPX_NAME_CASES").unwrap_or_else(|_| format!("{root_dir}/name-cases.json"));
    let reps: usize = std::env::var("SNAPX_NAME_REPETITIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
        .max(1);
    let limit: usize = std::env::var("SNAPX_NAME_LIMIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let scope = SearchScope {
        roots: vec![root],
        ..Default::default()
    };
    let rss_before = rss_kb();
    let start = Instant::now();
    let index = Index::build(&scope);
    let build_ms = start.elapsed().as_secs_f64() * 1000.0;
    let rss_after = rss_kb();
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(cases_path).unwrap()).unwrap();
    let mut results = Vec::new();
    for case in cases {
        let query = case["query"].as_str().unwrap();
        let mut times = Vec::new();
        let mut paths = vec![];
        for n in 0..=reps {
            let start = Instant::now();
            let hits = index.search(query, limit);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if n > 0 {
                times.push(elapsed)
            };
            paths = hits.iter().map(|x| x.path.clone()).collect::<Vec<_>>();
        }
        let exact_paths: Vec<_> = paths
            .iter()
            .filter(|path| exact_basename(query, path))
            .cloned()
            .collect();
        times.sort_by(|a, b| a.total_cmp(b));
        let intent = snapx_app::quick::intent::analyze(query);
        let allowed = !intent.question
            && !intent.explicit_web
            && !query.contains(':')
            && !query.contains('?')
            && !query.contains('؟')
            && !query.trim_start().starts_with("code ");
        let expected = case["expected"].as_str();
        let hit1 = expected.is_some_and(|x| paths.first().is_some_and(|p| p == x));
        let hit10 = expected.is_some_and(|x| paths.iter().any(|p| p == x));
        let false_positive = expected.is_none() && !paths.is_empty();
        results.push(json!({"query":query,"id":case["id"],"allowed_by_basic_gates":allowed,"exact_paths":exact_paths,"class":case["class"],"expected":expected,"top1":paths.first(),"top10":paths,"hit1":hit1,"hit10":hit10,"false_positive":false_positive,"p50_ms":times[times.len()/2],"p95_ms":times[((times.len()*95)/100).min(times.len()-1)]}));
    }
    println!("{}",serde_json::to_string_pretty(&json!({"build_ms":build_ms,"rss_before_kib":rss_before,"rss_after_kib":rss_after,"rss_delta_kib":rss_after.saturating_sub(rss_before),"results":results})).unwrap());
}
