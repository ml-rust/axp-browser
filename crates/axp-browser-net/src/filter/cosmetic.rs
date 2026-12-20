//! Cosmetic CSS selector index parsed from EasyList/uBlock `##` rules.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
struct DomainCosmeticRule {
    selector: String,
    exclude_domains: Vec<String>,
}

/// Index mapping hostnames to raw cosmetic CSS selectors from filter lists.
#[derive(Debug, Default, Clone)]
pub struct CosmeticRuleIndex {
    generic: Vec<(String, Vec<String>)>,
    by_domain: HashMap<String, Vec<DomainCosmeticRule>>,
}

impl CosmeticRuleIndex {
    /// Create an empty cosmetic rule index.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Return `true` when no cosmetic rules are indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.generic.is_empty() && self.by_domain.is_empty()
    }

    /// Parse and insert a single cosmetic filter line (`##selector`,
    /// `domain1,domain2##selector`, or `~excluded##selector`).
    ///
    /// Returns `true` when the line was recognized and indexed as a cosmetic rule.
    pub fn parse_and_insert(&mut self, raw_line: &str) -> bool {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            return false;
        }
        // Ignore exception (`#@#`) and procedural/scriptlet (`#?#`, `#+js`) rules here.
        if line.contains("#@#") || line.contains("#?#") || line.contains("#+js") {
            return false;
        }
        let Some((domains_part, selector_part)) = line.split_once("##") else {
            return false;
        };
        let selector = selector_part.trim();
        if selector.is_empty() {
            return false;
        }

        if domains_part.trim().is_empty() {
            self.generic.push((selector.to_owned(), Vec::new()));
            return true;
        }

        let mut include_domains = Vec::new();
        let mut exclude_domains = Vec::new();
        for token in domains_part.split(',') {
            let item = token.trim().trim_end_matches('.').to_ascii_lowercase();
            if item.is_empty() {
                continue;
            }
            if let Some(excluded) = item.strip_prefix('~') {
                if !excluded.is_empty() {
                    exclude_domains.push(excluded.to_owned());
                }
            } else {
                include_domains.push(item);
            }
        }

        if include_domains.is_empty() {
            self.generic.push((selector.to_owned(), exclude_domains));
            return true;
        }

        for domain in include_domains {
            self.by_domain
                .entry(domain)
                .or_default()
                .push(DomainCosmeticRule {
                    selector: selector.to_owned(),
                    exclude_domains: exclude_domains.clone(),
                });
        }
        true
    }

    /// Return all raw CSS selectors matching `host` (generic rules plus domain-specific rules
    /// after applying `~domain` exclusions).
    #[must_use]
    pub fn selectors_for_host(&self, host: &str) -> Vec<&str> {
        let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let mut out = Vec::new();

        for (selector, excludes) in &self.generic {
            if !host_matches_any(&normalized, excludes) {
                out.push(selector.as_str());
            }
        }

        if normalized.is_empty() {
            return out;
        }

        let mut cursor = normalized.as_str();
        loop {
            if let Some(rules) = self.by_domain.get(cursor) {
                for rule in rules {
                    if !host_matches_any(&normalized, &rule.exclude_domains) {
                        out.push(rule.selector.as_str());
                    }
                }
            }
            match cursor.split_once('.') {
                Some((_, parent)) => cursor = parent,
                None => break,
            }
        }

        out
    }
}

fn host_matches_any(host: &str, domains: &[String]) -> bool {
    domains
        .iter()
        .any(|domain| host_matches_domain(host, domain))
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_generic_domain_and_exclusion_cosmetic_rules() {
        let mut index = CosmeticRuleIndex::empty();
        assert!(index.parse_and_insert("##.global-ad"));
        assert!(index.parse_and_insert("~clean.example##.promo-banner"));
        assert!(index.parse_and_insert("news.example,blog.example##.sidebar-ad"));
        assert!(!index.parse_and_insert("! comment"));
        assert!(!index.parse_and_insert("||ads.example^"));
        assert!(!index.parse_and_insert("news.example#@#.allow"));

        let news_selectors = index.selectors_for_host("sub.news.example");
        assert!(news_selectors.contains(&".global-ad"));
        assert!(news_selectors.contains(&".promo-banner"));
        assert!(news_selectors.contains(&".sidebar-ad"));

        let clean_selectors = index.selectors_for_host("clean.example");
        assert!(clean_selectors.contains(&".global-ad"));
        assert!(!clean_selectors.contains(&".promo-banner"));
        assert!(!clean_selectors.contains(&".sidebar-ad"));
    }
}
