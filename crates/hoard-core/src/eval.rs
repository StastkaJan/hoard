//! Retrieval eval: parse `eval/queries.yaml` and score a search function (Recall@k, MRR).

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalSet {
    pub sources: Vec<EvalSource>,
    pub queries: Vec<EvalQuery>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalSource {
    pub name: String,
    pub root: String,
    pub kind: SourceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Code,
    Knowledge,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalQuery {
    pub id: String,
    pub source: String,
    pub query: String,
    pub expected: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Scores {
    pub recall: f64,
    pub mrr: f64,
    pub queries: usize,
    pub missed: Vec<String>,
}

/// Parses an eval file; query ids are unique, each names a declared source and expects
/// at least one path.
pub fn parse(text: &str) -> Result<EvalSet, String> {
    let set: EvalSet = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    let mut ids = std::collections::HashSet::new();
    for q in &set.queries {
        if !ids.insert(q.id.as_str()) {
            return Err(format!("query {}: duplicate id", q.id));
        }
        if q.expected.is_empty() {
            return Err(format!("query {}: empty expected", q.id));
        }
        if !set.sources.iter().any(|s| s.name == q.source) {
            return Err(format!("query {}: unknown source {}", q.id, q.source));
        }
    }
    Ok(set)
}

/// `\` -> `/` and no leading `./`, so Windows-style and relative results compare equal.
fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches("./").to_string()
}

/// Scores `search` (ranked paths per query) over the top `k`: a hit is any expected path
/// in the top k; MRR uses the rank of the first expected path within the top k.
pub fn score(set: &EvalSet, k: usize, mut search: impl FnMut(&EvalQuery) -> Vec<String>) -> Scores {
    let (mut hits, mut rr, mut missed) = (0usize, 0f64, Vec::new());
    for q in &set.queries {
        let expected: Vec<String> = q.expected.iter().map(|p| norm(p)).collect();
        let ranked = search(q);
        match ranked
            .iter()
            .take(k)
            .position(|p| expected.contains(&norm(p)))
        {
            Some(i) => {
                hits += 1;
                rr += 1.0 / (i + 1) as f64;
            }
            None => missed.push(q.id.clone()),
        }
    }
    let n = set.queries.len().max(1) as f64;
    Scores {
        recall: hits as f64 / n,
        mrr: rr / n,
        queries: set.queries.len(),
        missed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "
sources:
  - { name: s, root: ~/s, kind: code }
queries:
  - { id: a, source: s, query: alpha, expected: [a.rs] }
  - id: b
    source: s
    query: beta
    expected: [b.rs, b2.rs]
    note: two acceptable answers
";

    fn set() -> EvalSet {
        parse(FIXTURE).unwrap()
    }

    #[test]
    fn perfect_search_scores_one() {
        let s = score(&set(), 5, |q| q.expected.clone());
        assert_eq!((s.recall, s.mrr, s.queries), (1.0, 1.0, 2));
        assert!(s.missed.is_empty());
    }

    #[test]
    fn empty_search_scores_zero() {
        let s = score(&set(), 5, |_| vec![]);
        assert_eq!((s.recall, s.mrr), (0.0, 0.0));
        assert_eq!(s.missed, ["a", "b"]);
    }

    #[test]
    fn second_rank_hit_halves_mrr() {
        let s = score(&set(), 5, |q| vec!["x.rs".into(), q.expected[0].clone()]);
        assert_eq!((s.recall, s.mrr), (1.0, 0.5));
    }

    #[test]
    fn hit_below_k_is_a_miss() {
        let s = score(&set(), 1, |q| vec!["x.rs".into(), q.expected[0].clone()]);
        assert_eq!((s.recall, s.mrr), (0.0, 0.0));
    }

    #[test]
    fn unknown_source_is_rejected() {
        let err = parse(&FIXTURE.replace("source: s, query: alpha", "source: t, query: alpha"))
            .unwrap_err();
        assert!(err.contains("unknown source t"), "{err}");
    }

    #[test]
    fn empty_expected_is_rejected() {
        let err = parse(&FIXTURE.replace("expected: [a.rs]", "expected: []")).unwrap_err();
        assert!(err.contains("query a: empty expected"), "{err}");
    }

    #[test]
    fn duplicate_id_is_rejected() {
        let err = parse(&FIXTURE.replace("id: b", "id: a")).unwrap_err();
        assert!(err.contains("query a: duplicate id"), "{err}");
    }

    #[test]
    fn unknown_kind_is_rejected() {
        assert!(parse(&FIXTURE.replace("kind: code", "kind: docs")).is_err());
    }

    #[test]
    fn paths_are_normalised_before_comparing() {
        let set = parse(&FIXTURE.replace("[a.rs]", "[src/a.ts]")).unwrap();
        let s = score(&set, 5, |_| vec![".\\src\\a.ts".into()]);
        assert_eq!(s.missed, ["b"]);
    }
}
