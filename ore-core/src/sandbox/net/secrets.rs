//! Secrets for kernel-side credential injection (`inject_headers` in `[[network.rules]]`).
//!
//! A secret is resolved on the kernel host and added to an outbound request after the
//! egress check, so it never enters the sandbox. Sources, in order:
//!   1. the `ORE_SECRET_*` environment variable of the kernel process;
//!   2. `<ore_dir>/secrets.env`, loaded once at boot (`KEY=value` lines).
//!
//! Only `ORE_SECRET_*` names are accepted from either source, and an empty value counts as
//! not set: sending an empty credential is never intended. Values are never logged.

use ore_common::manifest::{is_valid_secret_name, parse_secrets_env};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

static FILE_SECRETS: OnceLock<BTreeMap<String, String>> = OnceLock::new();

/// Loads `secrets.env` once at boot. A missing file is not an error. Returns how many
/// secrets were loaded. Later calls keep the first load.
pub fn load_secrets_file(path: &Path) -> usize {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => {
            let _ = FILE_SECRETS.set(BTreeMap::new());
            return 0;
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().mode() & 0o077 != 0
        {
            crate::kprintln!(
                "-> [SECURITY WARNING] '{}' is readable by other users. Run: chmod 600 {}",
                path.display(),
                path.display()
            );
        }
    }

    let (secrets, ignored) = parse_secrets_env(&text);
    for key in ignored {
        crate::kprintln!(
            "-> [SECURITY WARNING] Ignoring '{}' in '{}': only ORE_SECRET_* names can be injected.",
            key,
            path.display()
        );
    }
    let count = secrets.len();
    let _ = FILE_SECRETS.set(secrets);
    count
}

/// Names of the secrets loaded from `secrets.env`, sorted (for the boot log; never values).
pub fn file_secret_names() -> Vec<String> {
    FILE_SECRETS
        .get()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// Resolves a secret: environment variable first, then `secrets.env`. Only non-empty
/// values of `ORE_SECRET_*` names are ever returned.
pub fn lookup(name: &str) -> Option<String> {
    lookup_in(name, FILE_SECRETS.get())
}

fn lookup_in(name: &str, file: Option<&BTreeMap<String, String>>) -> Option<String> {
    if !is_valid_secret_name(name) {
        return None;
    }
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            file.and_then(|m| m.get(name))
                .filter(|v| !v.is_empty())
                .cloned()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_only_resolves_ore_secret_names() {
        // SAFETY: set_var is only unsafe with concurrent readers of the same variable;
        // these names are unique to this test.
        unsafe {
            std::env::set_var("ORE_SECRET_LOOKUP_TEST", "from-env");
            std::env::set_var("LOOKUP_TEST_NOT_ALLOWED", "x");
        }
        assert_eq!(
            lookup("ORE_SECRET_LOOKUP_TEST").as_deref(),
            Some("from-env")
        );
        assert_eq!(lookup("LOOKUP_TEST_NOT_ALLOWED"), None);
    }

    #[test]
    fn env_var_wins_over_secrets_file() {
        // SAFETY: see above; the name is unique to this test.
        unsafe { std::env::set_var("ORE_SECRET_PRECEDENCE_TEST", "from-env") };
        let (file, _) =
            parse_secrets_env("ORE_SECRET_PRECEDENCE_TEST=from-file\nORE_SECRET_FILE_ONLY=f");
        assert_eq!(
            lookup_in("ORE_SECRET_PRECEDENCE_TEST", Some(&file)).as_deref(),
            Some("from-env")
        );
        assert_eq!(
            lookup_in("ORE_SECRET_FILE_ONLY", Some(&file)).as_deref(),
            Some("f")
        );
        assert_eq!(lookup_in("ORE_SECRET_NOWHERE", Some(&file)), None);
    }

    #[test]
    fn empty_values_count_as_not_set() {
        // SAFETY: see above; the names are unique to this test.
        unsafe {
            std::env::set_var("ORE_SECRET_EMPTY_ENV_TEST", "");
            std::env::set_var("ORE_SECRET_EMPTY_BOTH_TEST", "");
        }
        let (file, _) = parse_secrets_env(
            "ORE_SECRET_EMPTY_ENV_TEST=from-file\nORE_SECRET_EMPTY_BOTH_TEST=\"\"",
        );
        // An empty env var falls through to the file; empty in both is not set.
        assert_eq!(
            lookup_in("ORE_SECRET_EMPTY_ENV_TEST", Some(&file)).as_deref(),
            Some("from-file")
        );
        assert_eq!(lookup_in("ORE_SECRET_EMPTY_BOTH_TEST", Some(&file)), None);
    }
}
