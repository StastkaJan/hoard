//! Ranking: fuse candidate lists with RRF, apply boosts, shape into grouped, budget-trimmed hits.

use serde::Serialize;

use crate::model::ChunkId;
use crate::query::Analyzed;

/// RRF damping constant (architecture: Retrieval pipeline, step 3).
pub const RRF_K: f64 = 60.0;
/// Default result size from the spec: ~2k tokens.
pub const DEFAULT_TOKEN_BUDGET: usize = 2000;

// Boosts are multiplicative on the RRF score; one RRF rank step near the top is ~2 %.
/// The chunk defines the identifier asked for: "where is X" wants the definition first.
const DEFINITION_BOOST: f64 = 2.0;
/// Exact case-sensitive identifier in content/symbol beats BM25 hits on its split parts.
const MENTION_BOOST: f64 = 1.5;
/// Tests mention every identifier; src answers the question unless tests were asked for.
const TEST_PENALTY: f64 = 0.5;

/// Which candidate query a chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Keyword,
    Vector,
    Symbol,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: ChunkId,
    pub source: String,
    pub path: String,
    pub lang: String,
    pub is_test: bool,
    pub kind: String,
    pub symbol: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub content: String,
    /// 1-based rank in each list the chunk appeared in.
    pub ranks: Vec<(List, u32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    pub candidate: Candidate,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    /// `path:start-end`.
    pub loc: String,
    pub symbol: Option<String>,
    pub score: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileHits {
    pub source: String,
    pub path: String,
    /// Ordered by line.
    pub hits: Vec<Hit>,
}

/// Per-list RRF weight. Vector counts double: BM25 on natural-language queries is noisy and
/// equal weights let its hits tie the vector ones (eval 2.2: hybrid 0.97/0.84 -> 1.00/0.86).
fn weight(list: List) -> f64 {
    match list {
        List::Keyword | List::Symbol => 1.0,
        List::Vector => 2.0,
    }
}

fn rrf_term(rank: u32, k: f64) -> f64 {
    1.0 / (k + f64::from(rank))
}

/// RRF base from each candidate's ranks, then boosts; best first.
pub fn score(candidates: Vec<Candidate>, q: &Analyzed, include_tests: bool) -> Vec<Scored> {
    let mut out: Vec<Scored> = candidates
        .into_iter()
        .map(|c| {
            let mut s: f64 = c
                .ranks
                .iter()
                .map(|&(l, r)| weight(l) * rrf_term(r, RRF_K))
                .sum();
            // Methods are named `Type.method`, so `method` also names their definition.
            let defines = |id: &String| {
                c.symbol.as_deref().is_some_and(|sym| {
                    sym == id
                        || sym
                            .strip_suffix(id.as_str())
                            .is_some_and(|head| head.ends_with('.'))
                })
            };
            if q.symbols.iter().any(defines) {
                s *= DEFINITION_BOOST;
            } else if q.identifiers.iter().any(|id| {
                c.content.contains(id.as_str())
                    || c.symbol
                        .as_deref()
                        .is_some_and(|sym| sym.contains(id.as_str()))
            }) {
                s *= MENTION_BOOST;
            }
            if c.is_test && !include_tests {
                s *= TEST_PENALTY;
            }
            Scored {
                candidate: c,
                score: s,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(a.candidate.id.cmp(&b.candidate.id))
    });
    out
}

/// Take the top `limit` (input best-first, as `score` returns), trim snippets so
/// loc + symbol + snippet text fits `token_budget` (4 chars/token), group by file.
pub fn shape(scored: &[Scored], limit: usize, token_budget: usize) -> Vec<FileHits> {
    shape_with_context(scored, limit, Vec::new(), token_budget)
}

/// `expand`: shapes the top `limit` exactly as `shape` does, then adds each `context` chunk
/// not already among them, once, with score 0 (context, not a match), from what budget is left.
pub fn shape_with_context(
    scored: &[Scored],
    limit: usize,
    context: Vec<Candidate>,
    token_budget: usize,
) -> Vec<FileHits> {
    let top = &scored[..limit.min(scored.len())];
    let mut remaining = token_budget * 4;
    let mut files: Vec<FileHits> = Vec::new();
    add_hits(&mut files, top, &mut remaining);
    let mut extra: Vec<Scored> = Vec::new();
    for c in context {
        if top.iter().chain(&extra).all(|s| s.candidate.id != c.id) {
            extra.push(Scored {
                candidate: c,
                score: 0.0,
            });
        }
    }
    add_hits(&mut files, &extra, &mut remaining);
    for f in &mut files {
        f.hits.sort_by_key(|h| start_line(&h.loc));
    }
    files
}

/// Appends `hits` to `files`, each trimmed to a fair share of `remaining` chars.
fn add_hits(files: &mut Vec<FileHits>, hits: &[Scored], remaining: &mut usize) {
    for (i, s) in hits.iter().enumerate() {
        let c = &s.candidate;
        let loc = format!("{}:{}-{}", c.path, c.start_line, c.end_line);
        let overhead = loc.len() + c.symbol.as_ref().map_or(0, String::len);
        if overhead > *remaining {
            break;
        }
        // Fair share of what is left, so short snippets pass their slack down the list.
        let share = *remaining / (hits.len() - i);
        let snippet = trim(&c.content, share.saturating_sub(overhead));
        *remaining -= overhead + snippet.len();
        let hit = Hit {
            loc,
            symbol: c.symbol.clone(),
            score: s.score,
            snippet: snippet.to_string(),
        };
        match files
            .iter_mut()
            .find(|f| f.source == c.source && f.path == c.path)
        {
            Some(f) => f.hits.push(hit),
            None => files.push(FileHits {
                source: c.source.clone(),
                path: c.path.clone(),
                hits: vec![hit],
            }),
        }
    }
}

fn start_line(loc: &str) -> u32 {
    loc.rsplit_once(':')
        .and_then(|(_, r)| r.split('-').next()?.parse().ok())
        .unwrap_or(0)
}

/// Longest prefix within `max` bytes, cut at the last line break when there is one.
fn trim(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let head = &s[..s.floor_char_boundary(max)];
    head.rfind('\n').map_or(head, |i| &head[..i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::analyze;

    fn cand(id: ChunkId, path: &str, symbol: Option<&str>, content: &str, rank: u32) -> Candidate {
        Candidate {
            id,
            source: "s".into(),
            path: path.into(),
            lang: "rust".into(),
            is_test: false,
            kind: "function".into(),
            symbol: symbol.map(Into::into),
            start_line: id as u32 * 10,
            end_line: id as u32 * 10 + 5,
            content: content.into(),
            ranks: vec![(List::Keyword, rank)],
        }
    }

    #[test]
    fn vector_rank_outweighs_keyword_rank() {
        let q = analyze("how are fights seeded");
        let mut kw = cand(1, "a.rs", None, "x", 1);
        let mut vec = cand(2, "b.rs", None, "x", 1);
        vec.ranks = vec![(List::Vector, 1)];
        let mut both = cand(3, "c.rs", None, "x", 3);
        both.ranks.push((List::Vector, 3));
        let out = score(vec![kw.clone(), vec, both], &q, false);
        let ids: Vec<ChunkId> = out.iter().map(|s| s.candidate.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
        // Symbol hits keep keyword weight.
        kw.ranks = vec![(List::Symbol, 1)];
        assert!((score(vec![kw], &q, false)[0].score - 1.0 / 61.0).abs() < 1e-12);
    }

    #[test]
    fn definition_outranks_mention_outranks_plain() {
        let q = analyze("where is getUserById");
        let out = score(
            vec![
                cand(1, "a.rs", None, "fn other() {}", 1),
                cand(2, "b.rs", None, "let u = getUserById(1);", 2),
                cand(3, "c.rs", Some("getUserById"), "fn getUserById() {}", 5),
                // Case-sensitive: lowercase mention gets no boost.
                cand(4, "d.rs", None, "getuserbyid", 1),
            ],
            &q,
            false,
        );
        let ids: Vec<ChunkId> = out.iter().map(|s| s.candidate.id).collect();
        assert_eq!(ids, vec![3, 2, 1, 4]);
    }

    #[test]
    fn method_symbol_counts_as_definition() {
        let q = analyze("keywordCandidates");
        let out = score(
            vec![
                cand(1, "a.rs", None, "s.keywordCandidates(x)", 1),
                cand(2, "b.rs", Some("Store.keywordCandidates"), "fn x() {}", 3),
                // A suffix without the `.` separator is not the same name.
                cand(3, "c.rs", Some("MykeywordCandidates"), "fn y() {}", 2),
            ],
            &q,
            false,
        );
        let ids: Vec<ChunkId> = out.iter().map(|s| s.candidate.id).collect();
        assert_eq!(ids, vec![2, 1, 3]);
    }

    #[test]
    fn tests_down_ranked_unless_included() {
        let q = analyze("parse config");
        let mut t = cand(1, "tests/a.rs", None, "x", 1);
        t.is_test = true;
        let src = cand(2, "src/a.rs", None, "x", 2);
        let ids = |inc| -> Vec<ChunkId> {
            score(vec![t.clone(), src.clone()], &q, inc)
                .iter()
                .map(|s| s.candidate.id)
                .collect()
        };
        assert_eq!(ids(false), vec![2, 1]);
        assert_eq!(ids(true), vec![1, 2]);
    }

    #[test]
    fn shape_groups_by_file_in_line_order() {
        let q = analyze("x");
        let scored = score(
            vec![
                cand(3, "a.rs", Some("late"), "c", 1),
                cand(5, "b.rs", None, "b", 2),
                cand(1, "a.rs", Some("early"), "a", 3),
            ],
            &q,
            false,
        );
        let out = shape(&scored, 10, DEFAULT_TOKEN_BUDGET);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].path, "a.rs");
        let locs: Vec<&str> = out[0].hits.iter().map(|h| h.loc.as_str()).collect();
        assert_eq!(locs, vec!["a.rs:10-15", "a.rs:30-35"]);
        assert_eq!(out[0].hits[0].symbol.as_deref(), Some("early"));
        assert_eq!(out[1].path, "b.rs");
        assert_eq!(shape(&scored, 1, DEFAULT_TOKEN_BUDGET)[0].hits.len(), 1);
    }

    #[test]
    fn shape_respects_budget() {
        let big = "line of code here\n".repeat(500);
        let scored: Vec<Scored> = (1..=20)
            .map(|i| Scored {
                candidate: cand(i, &format!("f{i}.rs"), Some("sym"), &big, 1),
                score: 1.0 / i as f64,
            })
            .collect();
        let budget = 200;
        let out = shape(&scored, 20, budget);
        let chars: usize = out
            .iter()
            .flat_map(|f| &f.hits)
            .map(|h| h.loc.len() + h.symbol.as_ref().map_or(0, String::len) + h.snippet.len())
            .sum();
        assert!(chars <= budget * 4, "{chars}");
        assert_eq!(out.len(), 20);
        assert!(out[0].hits[0].snippet.ends_with("here"));
        // Short content passes its slack on: one tiny hit leaves room for the next.
        let mixed = vec![
            Scored {
                candidate: cand(1, "a.rs", None, "x", 1),
                score: 2.0,
            },
            Scored {
                candidate: cand(2, "b.rs", None, &big, 1),
                score: 1.0,
            },
        ];
        let out = shape(&mixed, 2, budget);
        assert!(out[1].hits[0].snippet.len() > budget * 4 / 2);
    }

    #[test]
    fn context_appends_new_chunks_once() {
        let top = vec![Scored {
            candidate: cand(2, "a.rs", None, "hit", 1),
            score: 1.0,
        }];
        let ctx = vec![
            cand(1, "a.rs", None, "before", 1),
            cand(2, "a.rs", None, "hit", 1),
            cand(1, "a.rs", None, "before", 1),
        ];
        let files = shape_with_context(&top, 1, ctx, DEFAULT_TOKEN_BUDGET);
        let got: Vec<(&str, f64)> = files[0]
            .hits
            .iter()
            .map(|h| (h.loc.as_str(), h.score))
            .collect();
        assert_eq!(got, vec![("a.rs:10-15", 0.0), ("a.rs:20-25", 1.0)]);
    }

    #[test]
    fn context_only_gets_the_budget_matches_leave() {
        let big = "line of code here
"
        .repeat(100);
        let top = vec![Scored {
            candidate: cand(2, "a.rs", None, &big, 1),
            score: 1.0,
        }];
        let ctx = vec![
            cand(1, "a.rs", None, &big, 1),
            cand(3, "a.rs", None, &big, 1),
        ];
        let plain = shape(&top, 1, 500);
        let expanded = shape_with_context(&top, 1, ctx, 500);
        let hit = |f: &[FileHits]| {
            f[0].hits
                .iter()
                .find(|h| h.score > 0.0)
                .unwrap()
                .snippet
                .len()
        };
        assert_eq!(hit(&expanded), hit(&plain));
    }

    #[test]
    fn empty_in_empty_out() {
        assert!(score(vec![], &analyze(""), false).is_empty());
        assert!(shape(&[], 10, DEFAULT_TOKEN_BUDGET).is_empty());
    }
}
