//! High-level browser AI pipelines and local TF-IDF semantic history search.

use std::collections::{HashMap, HashSet, VecDeque};

/// Maximum number of visits retained in [`SemanticHistoryIndex`].
pub const MAX_HISTORY_DOCS: usize = 2_048;

/// Maximum number of tokens indexed per visit in [`SemanticHistoryIndex`].
pub const MAX_TOKENS_PER_DOC: usize = 512;

use axp_browser_proto::{AiCapabilityKind, AiMode};

use crate::cancel::CancelToken;
use crate::error::AiError;
use crate::framing::{UntrustedDocument, frame_untrusted_content};
use crate::provider::{AiRequest, AiResponse};
use crate::router::AiRouter;

/// Summarize one untrusted web page using isolated prompt framing.
pub async fn summarize_page(
    router: &AiRouter,
    doc: UntrustedDocument<'_>,
    max_tokens: u32,
    cancel: &mut CancelToken,
) -> Result<AiResponse, AiError> {
    let framed = frame_untrusted_content(
        "Write a concise factual summary of the document below.",
        &[doc],
    )?;
    let req = AiRequest {
        capability: AiCapabilityKind::Summarize,
        system_instruction: framed.system_instruction,
        user_content: framed.user_content,
        max_tokens,
    };
    router.complete(&req, cancel).await
}

/// Answer a question across multiple untrusted open tab documents.
pub async fn cross_tab_qa(
    router: &AiRouter,
    question: &str,
    tabs: &[UntrustedDocument<'_>],
    max_tokens: u32,
    cancel: &mut CancelToken,
) -> Result<AiResponse, AiError> {
    if question.trim().is_empty() {
        return Err(AiError::InvalidInput(
            "question must not be empty".to_owned(),
        ));
    }
    let instruction = format!(
        "Answer the following question using only facts from the documents below: {}",
        question.trim()
    );
    let framed = frame_untrusted_content(&instruction, tabs)?;
    let req = AiRequest {
        capability: AiCapabilityKind::CrossTabQa,
        system_instruction: framed.system_instruction,
        user_content: framed.user_content,
        max_tokens,
    };
    router.complete(&req, cancel).await
}

/// Convert extracted table text into RFC 4180 CSV.
pub async fn table_to_csv(
    router: &AiRouter,
    table_doc: UntrustedDocument<'_>,
    max_tokens: u32,
    cancel: &mut CancelToken,
) -> Result<AiResponse, AiError> {
    let framed = frame_untrusted_content(
        "Convert the table data in the document below into valid RFC 4180 CSV with no prose.",
        &[table_doc],
    )?;
    let req = AiRequest {
        capability: AiCapabilityKind::TableToCsv,
        system_instruction: framed.system_instruction,
        user_content: framed.user_content,
        max_tokens,
    };
    router.complete(&req, cancel).await
}

/// One ranked match returned by [`SemanticHistoryIndex::search`].
#[derive(Debug, Clone, PartialEq)]
pub struct HistorySearchHit {
    /// Visited page URL.
    pub url: String,
    /// Visited page title.
    pub title: String,
    /// Cosine-similarity TF-IDF relevance score in `[0.0, 1.0]`.
    pub score: f64,
}

#[derive(Debug, Clone)]
struct IndexedVisit {
    url: String,
    title: String,
    term_counts: HashMap<String, usize>,
    total_terms: usize,
}

/// Pure-Rust local TF-IDF cosine-similarity index for non-ephemeral browsing history.
#[derive(Debug, Default, Clone)]
pub struct SemanticHistoryIndex {
    docs: VecDeque<IndexedVisit>,
    doc_freq: HashMap<String, usize>,
}

impl SemanticHistoryIndex {
    /// Create an empty local history index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the number of indexed visits.
    #[must_use]
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// Return `true` when the index contains no visits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Index a page visit. Strictly a no-op when `is_ephemeral` or `ai_mode == AiMode::Disabled`.
    pub fn index_visit(
        &mut self,
        url: &str,
        title: &str,
        text: &str,
        is_ephemeral: bool,
        ai_mode: AiMode,
    ) {
        if is_ephemeral || ai_mode == AiMode::Disabled {
            return;
        }
        let mut term_counts: HashMap<String, usize> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut total_terms = 0usize;

        for token in tokenize(title)
            .into_iter()
            .chain(tokenize(text))
            .take(MAX_TOKENS_PER_DOC)
        {
            *term_counts.entry(token.clone()).or_insert(0) += 1;
            seen.insert(token);
            total_terms += 1;
        }

        while self.docs.len() >= MAX_HISTORY_DOCS {
            if let Some(evicted) = self.docs.pop_front() {
                for term in evicted.term_counts.into_keys() {
                    if let Some(freq) = self.doc_freq.get_mut(&term) {
                        *freq = freq.saturating_sub(1);
                        if *freq == 0 {
                            self.doc_freq.remove(&term);
                        }
                    }
                }
            }
        }

        for term in seen {
            *self.doc_freq.entry(term).or_insert(0) += 1;
        }

        self.docs.push_back(IndexedVisit {
            url: url.to_owned(),
            title: title.to_owned(),
            term_counts,
            total_terms,
        });
    }

    /// Search indexed visits ranked by TF-IDF cosine similarity.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<HistorySearchHit> {
        if limit == 0 || self.docs.is_empty() {
            return Vec::new();
        }
        let mut query_counts: HashMap<String, usize> = HashMap::new();
        let mut query_total = 0usize;
        for token in tokenize(query) {
            *query_counts.entry(token).or_insert(0) += 1;
            query_total += 1;
        }
        if query_total == 0 {
            return Vec::new();
        }

        let doc_count = self.docs.len() as f64;
        let query_vec = tfidf_vector(&query_counts, query_total, &self.doc_freq, doc_count);
        let query_norm = vec_norm(&query_vec);
        if query_norm == 0.0 {
            return Vec::new();
        }

        let mut hits: Vec<HistorySearchHit> = self
            .docs
            .iter()
            .filter_map(|doc| {
                let doc_vec =
                    tfidf_vector(&doc.term_counts, doc.total_terms, &self.doc_freq, doc_count);
                let doc_norm = vec_norm(&doc_vec);
                if doc_norm == 0.0 {
                    return None;
                }
                let dot = query_vec
                    .iter()
                    .filter_map(|(term, q_w)| doc_vec.get(term).map(|d_w| q_w * d_w))
                    .sum::<f64>();
                if dot <= 0.0 {
                    return None;
                }
                Some(HistorySearchHit {
                    url: doc.url.clone(),
                    title: doc.title.clone(),
                    score: (dot / (query_norm * doc_norm)).clamp(0.0, 1.0),
                })
            })
            .collect();

        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(limit);
        hits
    }
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| part.len() >= 2)
        .map(str::to_lowercase)
        .collect()
}

fn tfidf_vector(
    counts: &HashMap<String, usize>,
    total_terms: usize,
    doc_freq: &HashMap<String, usize>,
    doc_count: f64,
) -> HashMap<String, f64> {
    if total_terms == 0 {
        return HashMap::new();
    }
    let denom = total_terms as f64;
    counts
        .iter()
        .map(|(term, &count)| {
            let tf = (count as f64) / denom;
            let df = doc_freq.get(term).copied().unwrap_or(0) as f64;
            let idf = ((doc_count + 1.0) / (df + 1.0)).ln() + 1.0;
            (term.clone(), tf * idf)
        })
        .collect()
}

fn vec_norm(vec: &HashMap<String, f64>) -> f64 {
    vec.values().map(|w| w * w).sum::<f64>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_history_index_skips_disabled_and_ephemeral() {
        let mut idx = SemanticHistoryIndex::new();
        idx.index_visit(
            "https://private.example",
            "Secret",
            "ephemeral token",
            true,
            AiMode::Local,
        );
        idx.index_visit(
            "https://disabled.example",
            "Off",
            "disabled mode",
            false,
            AiMode::Disabled,
        );
        assert!(idx.is_empty());
        assert!(idx.search("secret", 5).is_empty());
    }

    #[test]
    fn semantic_history_index_ranks_relevant_visit_first() {
        let mut idx = SemanticHistoryIndex::new();
        idx.index_visit(
            "https://rust.example",
            "Rust Async Runtime",
            "Tokio channels and futures enable cooperative cancellation.",
            false,
            AiMode::Local,
        );
        idx.index_visit(
            "https://cooking.example",
            "Sourdough Bread",
            "Mix flour water salt and wild starter yeast.",
            false,
            AiMode::Local,
        );
        let hits = idx.search("tokio cancellation futures", 2);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://rust.example");
        assert!(hits[0].score > 0.0);
        assert!(hits[0].score <= 1.0);
    }

    #[test]
    fn semantic_history_index_evicts_oldest_and_cleans_doc_freq() {
        let mut idx = SemanticHistoryIndex::new();
        idx.index_visit(
            "https://oldest.example",
            "Oldest",
            "uniquefirsttoken",
            false,
            AiMode::Local,
        );
        for i in 0..MAX_HISTORY_DOCS {
            idx.index_visit(
                &format!("https://p{i}.example"),
                "Page",
                "commonword",
                false,
                AiMode::Local,
            );
        }
        assert_eq!(idx.len(), MAX_HISTORY_DOCS);
        assert!(!idx.doc_freq.contains_key("uniquefirsttoken"));
        assert!(idx.search("uniquefirsttoken", 5).is_empty());
    }
}
