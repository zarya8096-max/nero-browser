use nero_core::sym;
use nero_dom::{Document, NodeKind};
use serde::{Deserialize, Serialize};

/// Passive gate / human-verification detector.
///
/// Nero Browser NEVER attempts to solve, click through, compute, or bypass CAPTCHAs or
/// anti-bot challenges. Instead, it cleanly detects when a page is gated so the agent can
/// halt immediately and hand off to a human operator in a visible UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateReport {
    pub gated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub human_handoff_required: bool,
    pub recommended_action: String,
}

impl GateReport {
    pub fn clear() -> Self {
        Self {
            gated: false,
            provider: None,
            reason: None,
            human_handoff_required: false,
            recommended_action: "proceed".into(),
        }
    }

    fn blocked(provider: &str, reason: &str) -> Self {
        Self {
            gated: true,
            provider: Some(provider.into()),
            reason: Some(reason.into()),
            human_handoff_required: true,
            recommended_action:
                "halt_and_request_human_verification: do not attempt automated bypass".into(),
        }
    }
}

pub fn detect_access_gate(doc: &Document, http_status: Option<u16>) -> GateReport {
    let title_lower = doc.title().to_ascii_lowercase();

    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element {
            continue;
        }
        let src = doc.get_attr(id, sym::SRC).unwrap_or("").to_ascii_lowercase();
        let cls = doc.class_attr(id).unwrap_or("").to_ascii_lowercase();
        let eid = doc.id_attr(id).unwrap_or("").to_ascii_lowercase();

        if src.contains("challenges.cloudflare.com/turnstile")
            || cls.contains("cf-turnstile")
            || eid.contains("cf-challenge")
        {
            return GateReport::blocked(
                "Cloudflare Turnstile",
                "Detected Cloudflare human-verification challenge element",
            );
        }
        if src.contains("google.com/recaptcha")
            || src.contains("recaptcha.net")
            || cls.contains("g-recaptcha")
        {
            return GateReport::blocked(
                "reCAPTCHA",
                "Detected Google reCAPTCHA verification widget",
            );
        }
        if src.contains("hcaptcha.com") || cls.contains("h-captcha") {
            return GateReport::blocked("hCaptcha", "Detected hCaptcha verification widget");
        }
        if src.contains("altcha") || n.tag.as_str() == "altcha-widget" {
            return GateReport::blocked("Altcha", "Detected Altcha verification widget");
        }
    }

    if title_lower.contains("just a moment")
        || title_lower.contains("attention required")
        || title_lower.contains("verify you are human")
        || title_lower.contains("access denied")
    {
        return GateReport::blocked(
            "Interstitial Gate",
            "Page title indicates an interactive human-verification interstitial",
        );
    }

    if matches!(http_status, Some(403 | 429 | 503)) {
        let body_lower = doc.inner_text(doc.root()).to_ascii_lowercase();
        if body_lower.contains("verify you are human")
            || body_lower.contains("captcha")
            || body_lower.contains("enable javascript and cookies to continue")
        {
            return GateReport::blocked(
                "HTTP Access Gate",
                "HTTP challenge status with human-verification prompt",
            );
        }
    }

    GateReport::clear()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn detects_captcha_gate_for_clean_human_handoff() {
        let html = r#"<html><head><title>Verify</title></head><body><div class="g-recaptcha" data-sitekey="abc"></div></body></html>"#;
        let doc = parse_html(html);
        let rep = detect_access_gate(&doc, Some(200));
        assert!(rep.gated);
        assert!(rep.human_handoff_required);
        assert_eq!(rep.provider.as_deref(), Some("reCAPTCHA"));
    }

    #[test]
    fn passes_normal_pages() {
        let doc = parse_html("<html><head><title>Article</title></head><body><p>Hello</p></body></html>");
        let rep = detect_access_gate(&doc, Some(200));
        assert!(!rep.gated);
        assert!(!rep.human_handoff_required);
    }
}
