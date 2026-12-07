//! The models RoHand knows by name. Most names are a base model at one reasoning effort (gpt-5.6-sol-low is
//! gpt-5.6-sol at low effort): the meter prices them as the base model, and the effort in the name is the one sent.
//! A name RoHand does not know works the same way, sent as it is.

/// A model family and the names it is offered under.
#[derive(Debug, PartialEq)]
pub struct Family {
    pub label: &'static str,
    pub base: &'static str,
    /// What follows the base and a dash in each name; an empty variant is the base's own name.
    pub variants: &'static [&'static str],
}

const LOW_TO_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const NONE_TO_MAX: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const MINIMAL_TO_MAX: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

pub static FAMILIES: &[Family] = &[
    Family { label: "Claude Fable 5.2", base: "claude-fable-5-2", variants: LOW_TO_MAX },
    Family { label: "Claude Opus 5.5", base: "claude-opus-5-5", variants: LOW_TO_MAX },
    Family { label: "Claude Sonnet 5.5", base: "claude-sonnet-5-5", variants: LOW_TO_MAX },
    Family { label: "Composer 2.5", base: "composer-2.5", variants: &["", "fast"] },
    Family { label: "Gemini 4 Neon", base: "gemini-4-neon", variants: &["low", "medium", "high", "xhigh"] },
    Family { label: "GPT-5.5", base: "gpt-5.5", variants: &["none", "low", "medium", "high", "extra-high"] },
    Family { label: "GPT-5.6 Luna", base: "gpt-5.6-luna", variants: NONE_TO_MAX },
    Family { label: "GPT-5.6 Sol", base: "gpt-5.6-sol", variants: NONE_TO_MAX },
    Family { label: "GPT-5.6 Terra", base: "gpt-5.6-terra", variants: NONE_TO_MAX },
    Family { label: "GPT-6.2 Astra", base: "gpt-6.2-astra", variants: LOW_TO_MAX },
    Family { label: "GPT-6.2 Sol", base: "gpt-6.2-sol", variants: LOW_TO_MAX },
    Family { label: "Kimi K3", base: "kimi-k3", variants: &["low", "high", "max"] },
    Family { label: "Muse Wonder 1.0", base: "muse-wonder-1.0", variants: MINIMAL_TO_MAX },
];

/// One of the names above.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Known {
    pub family: &'static Family,
    pub variant: &'static str,
}

impl Known {
    pub fn id(&self) -> String {
        match self.variant {
            "" => self.family.base.to_string(),
            v => format!("{}-{v}", self.family.base),
        }
    }

    /// The effort the name asks for, as the APIs spell it; None when the variant is not an effort (composer-2.5-fast).
    pub fn effort(&self) -> Option<&'static str> {
        match self.variant {
            "extra-high" => Some("xhigh"),
            v @ ("none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max") => Some(v),
            _ => None,
        }
    }

    /// The name the price table and the context windows know it by: the base for an effort, the name itself for
    /// another variant, which is priced on its own.
    pub fn base(&self) -> String {
        if self.effort().is_some() { self.family.base.to_string() } else { self.id() }
    }
}

/// The model's own name in lowercase, without a gateway account, provider path or tag:
/// anthropic/claude-opus-5-5@team-a -> claude-opus-5-5.
pub fn slug(model: &str) -> String {
    let name = model.split('@').next().unwrap_or("");
    name.rsplit('/').next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase()
}

pub fn all() -> impl Iterator<Item = Known> {
    FAMILIES.iter().flat_map(|family| family.variants.iter().map(move |&variant| Known { family, variant }))
}

/// The known name `model` is, also behind a gateway prefix (gw-gpt-5.6-sol-low) or a provider path.
pub fn find(model: &str) -> Option<Known> {
    let slug = slug(model);
    all()
        .filter(|k| {
            let id = k.id();
            slug == id || slug.ends_with(&format!("-{id}"))
        })
        .max_by_key(|k| k.id().len())
}

/// The effort `model`'s name asks for, when it is a known name with one.
pub fn effort_in_name(model: &str) -> Option<&'static str> {
    find(model).and_then(|k| k.effort())
}

/// One line per family, its label and names: `Kimi K3  kimi-k3-low, -high, -max`.
pub fn listing() -> Vec<String> {
    let width = FAMILIES.iter().map(|f| f.label.len()).max().unwrap_or(0);
    FAMILIES
        .iter()
        .map(|family| {
            let names: Vec<String> = family
                .variants
                .iter()
                .enumerate()
                .map(|(i, &variant)| if i == 0 { Known { family, variant }.id() } else { format!("-{variant}") })
                .collect();
            format!("{:<width$}  {}", family.label, names.join(", "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(base: &str, variants: &[&str]) -> Vec<String> {
        variants.iter().map(|v| if v.is_empty() { base.to_string() } else { format!("{base}-{v}") }).collect()
    }

    #[test]
    fn every_model_asked_for_is_known_once() {
        let five = ["low", "medium", "high", "xhigh", "max"];
        let six = ["none", "low", "medium", "high", "xhigh", "max"];
        let mut expected = Vec::new();
        for base in ["claude-fable-5-2", "claude-opus-5-5", "claude-sonnet-5-5", "gpt-6.2-astra", "gpt-6.2-sol"] {
            expected.extend(expand(base, &five));
        }
        for base in ["gpt-5.6-luna", "gpt-5.6-sol", "gpt-5.6-terra"] {
            expected.extend(expand(base, &six));
        }
        expected.extend(expand("composer-2.5", &["", "fast"]));
        expected.extend(expand("gemini-4-neon", &["low", "medium", "high", "xhigh"]));
        expected.extend(expand("gpt-5.5", &["none", "low", "medium", "high", "extra-high"]));
        expected.extend(expand("kimi-k3", &["low", "high", "max"]));
        expected.extend(expand("muse-wonder-1.0", &["minimal", "low", "medium", "high", "xhigh", "max"]));
        let mut known: Vec<String> = all().map(|k| k.id()).collect();
        assert_eq!(known.len(), 63);
        known.sort();
        expected.sort();
        assert_eq!(known, expected);
        for id in &known {
            assert_eq!(find(id).map(|k| k.id()).as_ref(), Some(id), "{id} is found as itself");
        }
    }

    #[test]
    fn a_name_carries_its_effort_also_behind_a_gateway() {
        assert_eq!(effort_in_name("gpt-5.6-sol-low"), Some("low"));
        assert_eq!(effort_in_name("gpt-5.5-extra-high"), Some("xhigh"));
        assert_eq!(effort_in_name("muse-wonder-1.0-minimal"), Some("minimal"));
        assert_eq!(effort_in_name("gpt-5.6-terra-none"), Some("none"));
        assert_eq!(effort_in_name("gw-claude-opus-5-5-max@team-a"), Some("max"));
        assert_eq!(effort_in_name("openrouter/kimi-k3-high"), Some("high"));
        assert_eq!(effort_in_name("Gemini-4-Neon-XHigh"), Some("xhigh"));
        assert_eq!(effort_in_name("composer-2.5-fast"), None);
        assert_eq!(effort_in_name("composer-2.5"), None);
        assert_eq!(effort_in_name("gpt-6.1-sol"), None);
        assert_eq!(effort_in_name("qwen3.8-max"), None, "a model tier, not an effort");
        assert_eq!(effort_in_name("claude-opus-5-5-huge"), None);
    }

    #[test]
    fn each_name_has_a_base_for_its_price() {
        assert_eq!(find("gw-gpt-6.2-astra-xhigh").unwrap().base(), "gpt-6.2-astra");
        assert_eq!(find("gpt-5.5-extra-high").unwrap().base(), "gpt-5.5");
        assert_eq!(find("composer-2.5").unwrap().base(), "composer-2.5");
        assert_eq!(find("gw-composer-2.5-fast").unwrap().base(), "composer-2.5-fast");
        assert!(find("gpt-5.6-sol").is_none(), "a base without an effort is not one of the names");
    }

    #[test]
    fn the_listing_has_a_line_per_family() {
        let lines = listing();
        assert_eq!(lines.len(), FAMILIES.len());
        assert!(lines.iter().any(|l| l.starts_with("Kimi K3 ") && l.ends_with("kimi-k3-low, -high, -max")));
        assert!(lines.iter().any(|l| l.ends_with("composer-2.5, -fast")));
        assert!(lines.iter().any(|l| l.ends_with("gpt-5.5-none, -low, -medium, -high, -extra-high")));
    }
}
