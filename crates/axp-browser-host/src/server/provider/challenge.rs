//! Strict compound anti-bot and CAPTCHA interstitial detection for `browser.observe`.

use axp_browser_ipc::WireNodeEntry;

/// Inspect projected semantic nodes and URL for explicit anti-bot challenge interstitials.
///
/// Requires compound vendor + challenge cues so normal pages, 403/404 responses, or articles
/// merely mentioning `"captcha"` return `None`.
#[cfg(test)]
pub(super) fn detect_challenge_interstitial(
    url: &str,
    nodes: &[WireNodeEntry],
) -> Option<&'static str> {
    detect_challenge_interstitial_multi(url, &[nodes])
}

/// Inspect root and child-frame semantic node slices and URL for explicit anti-bot interstitials.
///
/// Pre-sizes a single lowercase buffer across all slices to avoid per-node allocations.
pub(super) fn detect_challenge_interstitial_multi(
    url: &str,
    node_slices: &[&[WireNodeEntry]],
) -> Option<&'static str> {
    let cap: usize = node_slices
        .iter()
        .flat_map(|slice| slice.iter())
        .map(|node| node.label.len() + node.role.len() + 2)
        .sum();
    let mut text = String::with_capacity(cap);
    for slice in node_slices {
        for node in *slice {
            if !node.label.is_empty() {
                text.push(' ');
                push_ascii_lower(&mut text, &node.label);
            }
            if !node.role.is_empty() {
                text.push(' ');
                push_ascii_lower(&mut text, &node.role);
            }
        }
    }
    let url_lower = url.to_ascii_lowercase();

    if is_cloudflare_turnstile(&url_lower, &text) {
        return Some("cloudflare_turnstile");
    }
    if is_recaptcha(&text) {
        return Some("recaptcha");
    }
    if is_hcaptcha(&text) {
        return Some("hcaptcha");
    }
    if is_perimeterx(&text) {
        return Some("perimeterx");
    }
    if is_datadome(&text) {
        return Some("datadome");
    }
    None
}

fn push_ascii_lower(buf: &mut String, s: &str) {
    buf.extend(s.chars().map(|c| c.to_ascii_lowercase()));
}

fn is_cloudflare_turnstile(url_lower: &str, text: &str) -> bool {
    let interstitial_pair = text.contains("just a moment")
        && (text.contains("checking your browser")
            || text.contains("verify you are human")
            || text.contains("cloudflare"));
    let widget_pair = (text.contains("cf-turnstile")
        || url_lower.contains("challenges.cloudflare.com"))
        && (text.contains("verify")
            || text.contains("human")
            || text.contains("challenge")
            || text.contains("checkbox"));
    interstitial_pair || widget_pair
}

fn is_recaptcha(text: &str) -> bool {
    let checkbox_pair = text.contains("i'm not a robot")
        && (text.contains("recaptcha") || text.contains("checkbox") || text.contains("verify"));
    let challenge_pair = text.contains("recaptcha")
        && (text.contains("verify you are human")
            || text.contains("select all images")
            || text.contains("g-recaptcha"));
    checkbox_pair || challenge_pair
}

fn is_hcaptcha(text: &str) -> bool {
    text.contains("hcaptcha")
        && (text.contains("verify")
            || text.contains("challenge")
            || text.contains("i am human")
            || text.contains("checkbox"))
}

fn is_perimeterx(text: &str) -> bool {
    (text.contains("press & hold")
        || text.contains("press and hold")
        || text.contains("access to this page has been denied"))
        && (text.contains("perimeterx") || text.contains("px-captcha") || text.contains("human"))
}

fn is_datadome(text: &str) -> bool {
    text.contains("datadome")
        && (text.contains("verify")
            || text.contains("captcha")
            || text.contains("slide")
            || text.contains("access denied")
            || text.contains("blocked"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_ipc::NO_PARENT_SLOT;

    fn node(role: &str, label: &str) -> WireNodeEntry {
        WireNodeEntry {
            slot_index: 0,
            slot_generation: 1,
            parent_slot: NO_PARENT_SLOT,
            role: role.to_owned(),
            label: label.to_owned(),
            value: None,
            bounds: [0.0, 0.0, 100.0, 20.0],
            enabled: Some(true),
            focused: Some(false),
            selected: None,
            expanded: None,
        }
    }

    #[test]
    fn detects_all_supported_challenge_vendors() {
        assert_eq!(
            detect_challenge_interstitial(
                "https://shop.test/",
                &[
                    node("heading", "Just a moment..."),
                    node("text", "Checking your browser before accessing shop.test"),
                ],
            ),
            Some("cloudflare_turnstile")
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://challenges.cloudflare.com/cdn-cgi/challenge",
                &[node("checkbox", "Verify you are human")],
            ),
            Some("cloudflare_turnstile")
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://app.test/",
                &[
                    node("checkbox", "I'm not a robot"),
                    node("text", "reCAPTCHA"),
                ],
            ),
            Some("recaptcha")
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://app.test/",
                &[node("region", "hCaptcha verify you are human")],
            ),
            Some("hcaptcha")
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://app.test/",
                &[node("text", "Press & Hold to confirm you are a human")],
            ),
            Some("perimeterx")
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://app.test/",
                &[node("text", "DataDome access denied - slide to verify")],
            ),
            Some("datadome")
        );
    }

    #[test]
    fn avoids_false_positives_on_normal_pages_and_single_keywords() {
        assert_eq!(
            detect_challenge_interstitial(
                "https://blog.test/captcha-guide",
                &[
                    node("heading", "How CAPTCHA systems work"),
                    node(
                        "text",
                        "Modern sites mention Cloudflare and anti-bot checks."
                    ),
                ],
            ),
            None
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://api.test/missing",
                &[node("heading", "403 Forbidden")],
            ),
            None
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://api.test/404",
                &[node("heading", "404 Not Found")],
            ),
            None
        );
        assert_eq!(
            detect_challenge_interstitial(
                "https://www.cloudflare.com/",
                &[node("heading", "Cloudflare powers faster sites")],
            ),
            None
        );
    }

    #[test]
    fn detects_challenges_in_or_split_across_child_frames() {
        let root_benign = [node("heading", "Checkout")];
        let child_turnstile = [
            node("region", "cf-turnstile"),
            node("checkbox", "Verify you are human"),
        ];
        assert_eq!(
            detect_challenge_interstitial_multi(
                "https://shop.test/checkout",
                &[&root_benign, &child_turnstile],
            ),
            Some("cloudflare_turnstile")
        );

        let root_half = [node("checkbox", "I'm not a robot")];
        let child_half = [node("text", "reCAPTCHA")];
        assert_eq!(
            detect_challenge_interstitial_multi(
                "https://app.test/login",
                &[&root_half, &child_half],
            ),
            Some("recaptcha")
        );

        let child_hcaptcha = [node("region", "hCaptcha verify you are human")];
        assert_eq!(
            detect_challenge_interstitial_multi(
                "https://app.test/signup",
                &[&root_benign, &child_hcaptcha],
            ),
            Some("hcaptcha")
        );

        let child_benign = [node("button", "Pay now")];
        assert_eq!(
            detect_challenge_interstitial_multi(
                "https://shop.test/checkout",
                &[&root_benign, &child_benign],
            ),
            None
        );
    }
}
