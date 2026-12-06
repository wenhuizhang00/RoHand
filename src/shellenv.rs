//! The environment bash commands get (`shell_environment_policy`).
//!
//! RoHand does not sandbox commands, so this is not a security boundary; it keeps API keys and tokens out of commands
//! for people who ask for that, so the model does not see them in a command's output by accident.

use std::collections::BTreeMap;

use crate::config::EnvPolicy;
use crate::util::glob_match;

const CORE_ENV: [&str; 13] = [
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "PATH",
    "SHELL",
    "TERM",
    "TMPDIR",
    "USER",
    "TZ",
    "ROHAND_HOME",
    "ROHAND_SESSION",
];
const DEFAULT_EXCLUDES: [&str; 3] = ["*KEY*", "*SECRET*", "*TOKEN*"];

/// Defaults to inheriting everything, so workflows keep working; `ignore_default_excludes: false` drops variables
/// matching *KEY*, *SECRET* and *TOKEN* (case-insensitive).
pub fn filter_env(env: BTreeMap<String, String>, policy: Option<&EnvPolicy>) -> BTreeMap<String, String> {
    let Some(policy) = policy else { return env };
    let inherit = policy.inherit.as_deref().unwrap_or("all").to_lowercase();
    let mut out: BTreeMap<String, String> = match inherit.as_str() {
        "none" => BTreeMap::new(),
        "core" => env.into_iter().filter(|(k, _)| CORE_ENV.contains(&k.as_str())).collect(),
        _ => env,
    };
    let mut excludes: Vec<String> = Vec::new();
    if policy.ignore_default_excludes == Some(false) {
        excludes.extend(DEFAULT_EXCLUDES.iter().map(|s| s.to_string()));
    }
    excludes.extend(policy.exclude.iter().cloned());
    if !excludes.is_empty() {
        out.retain(|k, _| !excludes.iter().any(|p| glob_match(p, k)));
    }
    if !policy.include_only.is_empty() {
        out.retain(|k, _| policy.include_only.iter().any(|p| glob_match(p, k)));
    }
    for (k, v) in &policy.set {
        let value = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Null => continue,
            other => other.to_string(),
        };
        out.insert(k.clone(), value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> BTreeMap<String, String> {
        [("PATH", "/bin"), ("OPENAI_API_KEY", "sk"), ("GH_TOKEN", "t"), ("EDITOR", "vi")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn no_policy_inherits_everything() {
        assert_eq!(filter_env(env(), None).len(), 4);
    }

    #[test]
    fn default_excludes_drop_secrets() {
        let policy = EnvPolicy { ignore_default_excludes: Some(false), ..Default::default() };
        let out = filter_env(env(), Some(&policy));
        assert!(out.contains_key("PATH") && out.contains_key("EDITOR"));
        assert!(!out.contains_key("OPENAI_API_KEY") && !out.contains_key("GH_TOKEN"));
    }

    #[test]
    fn core_and_set() {
        let mut policy = EnvPolicy { inherit: Some("core".into()), ..Default::default() };
        policy.set.insert("FOO".into(), serde_json::Value::String("bar".into()));
        let out = filter_env(env(), Some(&policy));
        assert_eq!(out.keys().collect::<Vec<_>>(), vec!["FOO", "PATH"]);
    }
}
