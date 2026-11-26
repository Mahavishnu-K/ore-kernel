//! `ore manifest` credential setup: binds API keys to network rules as `inject_headers`,
//! so the kernel adds them to the agent's requests and the agent never sees a key.
//! Only `${ORE_SECRET_*}` references are written; the wizard never asks for a key.

use colored::*;
use inquire::ui::RenderConfig;
use inquire::validator::Validation;
use inquire::{Confirm, Select, Text};
use std::fs;
use std::process::exit;

use crate::utils::get_ore_dir;
use ore_common::manifest::{
    NetworkRule, SECRET_NAME_PREFIX, is_valid_secret_name, parse_secrets_env,
    validate_inject_header,
};

/// Suggests a secret name from a domain: `api.stripe.com` -> `ORE_SECRET_STRIPE`.
fn suggest_secret_name(domain: &str) -> String {
    let labels: Vec<&str> = domain.trim_end_matches('.').split('.').collect();
    let core = if labels.len() >= 2 {
        labels[labels.len() - 2]
    } else {
        labels[0]
    };
    let name: String = core
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "{}{}",
        SECRET_NAME_PREFIX,
        if name.is_empty() {
            "API".to_string()
        } else {
            name
        }
    )
}

/// Accepts `STRIPE`, `stripe` or `ORE_SECRET_STRIPE` and returns `ORE_SECRET_STRIPE`.
fn normalize_secret_name(input: &str) -> String {
    let upper = input.trim().to_ascii_uppercase().replace(['-', ' '], "_");
    if upper.starts_with(SECRET_NAME_PREFIX) {
        upper
    } else {
        format!("{}{}", SECRET_NAME_PREFIX, upper)
    }
}

/// Asks how one domain authenticates and adds the headers to its rule's `inject_headers`.
pub(crate) fn configure_credential(rule: &mut NetworkRule, theme: RenderConfig<'static>) {
    println!("\n  {} Credential for {}", "◆".cyan(), rule.domain.bold());

    let styles = vec![
        "Bearer token    (Authorization: Bearer <key>)  e.g. Stripe, OpenAI, GitHub",
        "API key header  (<header>: <key>)              e.g. Anthropic x-api-key",
        "Custom header   (any header name and format)",
    ];

    loop {
        let style = Select::new("How does this API expect the key?", styles.clone())
            .with_render_config(theme)
            .prompt()
            .unwrap_or_else(|_| exit(0));

        let secret = Text::new("Secret name on the kernel host:")
            .with_default(&suggest_secret_name(&rule.domain))
            .with_help_message(
                "Stored as an ORE_SECRET_* env var or in <ore_dir>/secrets.env. 'STRIPE' becomes ORE_SECRET_STRIPE.",
            )
            .with_validator(|input: &str| {
                let name = normalize_secret_name(input);
                as_validation(if is_valid_secret_name(&name) {
                    Ok(())
                } else {
                    Err(format!("'{}' must be {}[A-Z0-9_]+", name, SECRET_NAME_PREFIX))
                })
            })
            .with_render_config(theme)
            .prompt()
            .unwrap_or_else(|_| exit(0));
        let placeholder = format!("${{{}}}", normalize_secret_name(&secret));

        let (header, template) = if style == styles[0] {
            (
                "Authorization".to_string(),
                format!("Bearer {}", placeholder),
            )
        } else if style == styles[1] {
            (prompt_header_name(Some("x-api-key"), theme), placeholder)
        } else {
            let header = prompt_header_name(None, theme);
            let check_header = header.clone();
            let template = Text::new("Header value template:")
                .with_default(&format!("Token {}", placeholder))
                .with_help_message(
                    "Literal text plus ${ORE_SECRET_...} placeholders, filled in by the kernel",
                )
                .with_validator(move |input: &str| {
                    as_validation(validate_inject_header(&check_header, input))
                })
                .with_render_config(theme)
                .prompt()
                .unwrap_or_else(|_| exit(0));
            (header, template)
        };
        rule.inject_headers.insert(header, template);

        let another = Confirm::new(&format!("Add another header for {}?", rule.domain))
            .with_default(false)
            .with_help_message("e.g. a fixed version header such as anthropic-version")
            .with_render_config(theme)
            .prompt()
            .unwrap_or(false);
        if !another {
            break;
        }
    }

    // Credentials go out on every request this rule allows, so a narrower rule is safer.
    let paths = Text::new(&format!(
        "Paths on {} the credential may be sent to (comma-separated, blank = all):",
        rule.domain
    ))
    .with_help_message("e.g. /v1/* ; the agent can only reach these paths on this domain")
    .with_render_config(theme)
    .prompt()
    .unwrap_or_default();
    let paths: Vec<String> = paths
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !paths.is_empty() {
        rule.allowed_paths = paths;
    }
}

/// Turns a check from `ore_common::manifest` into a prompt validation result.
fn as_validation(result: Result<(), String>) -> Result<Validation, inquire::CustomUserError> {
    Ok(match result {
        Ok(()) => Validation::Valid,
        Err(e) => Validation::Invalid(e.into()),
    })
}

/// Asks for a header name that the kernel will accept for injection.
fn prompt_header_name(default: Option<&str>, theme: RenderConfig<'static>) -> String {
    let mut prompt = Text::new("Header name:")
        .with_validator(|input: &str| as_validation(validate_inject_header(input.trim(), "")))
        .with_render_config(theme);
    if let Some(default) = default {
        prompt = prompt.with_default(default);
    }
    prompt
        .prompt()
        .unwrap_or_else(|_| exit(0))
        .trim()
        .to_string()
}

/// Where a secret is currently configured, as far as this shell can tell; `None` if
/// nowhere. Reads `secrets.env` with the same parser the kernel uses.
fn secret_status(name: &str) -> Option<&'static str> {
    if std::env::var(name).is_ok_and(|v| !v.is_empty()) {
        return Some("set in this shell's environment");
    }
    let text = fs::read_to_string(get_ore_dir().join("secrets.env")).unwrap_or_default();
    let (file_secrets, _) = parse_secrets_env(&text);
    file_secrets
        .get(name)
        .filter(|v| !v.is_empty())
        .map(|_| "found in secrets.env")
}

/// Lists the secrets the agent's rules need and how to provide them (names only).
pub(crate) fn print_secret_instructions(rules: &[NetworkRule]) {
    let mut names: Vec<String> = rules.iter().flat_map(|r| r.secret_names()).collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return;
    }

    println!(
        "\n  {} The kernel needs these secrets before {} starts:",
        "ℹ".blue(),
        "ore-server".bold()
    );
    for name in &names {
        let status = match secret_status(name) {
            Some(found) => found.green().to_string(),
            None => "NOT SET YET".yellow().to_string(),
        };
        println!("      {:<28} {}", name, status);
    }
    println!(
        "    Add them to {} (one KEY=value per line, chmod 600) or set them as",
        get_ore_dir()
            .join("secrets.env")
            .display()
            .to_string()
            .cyan()
    );
    println!("    environment variables of the kernel process, then restart the kernel.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use ore_common::manifest::AppManifest;

    #[test]
    fn suggests_secret_names_from_domains() {
        assert_eq!(suggest_secret_name("api.stripe.com"), "ORE_SECRET_STRIPE");
        assert_eq!(suggest_secret_name("api.github.com"), "ORE_SECRET_GITHUB");
        assert_eq!(
            suggest_secret_name("my-api.example.co"),
            "ORE_SECRET_EXAMPLE"
        );
        assert_eq!(suggest_secret_name("localhost"), "ORE_SECRET_LOCALHOST");
        assert!(is_valid_secret_name(&suggest_secret_name(
            "api.open-ai.com"
        )));
    }

    #[test]
    fn normalizes_typed_secret_names() {
        assert_eq!(normalize_secret_name("stripe"), "ORE_SECRET_STRIPE");
        assert_eq!(normalize_secret_name(" ORE_SECRET_X "), "ORE_SECRET_X");
        assert_eq!(normalize_secret_name("my-key"), "ORE_SECRET_MY_KEY");
    }

    #[test]
    fn wizard_manifest_with_credentials_round_trips_through_toml() {
        let mut manifest = AppManifest {
            app_id: "payments_agent".to_string(),
            description: "Generated by ORE CLI".to_string(),
            version: "1.0.0".to_string(),
            ..Default::default()
        };
        manifest.network.network_enabled = true;
        let mut rule = NetworkRule {
            domain: "api.anthropic.com".to_string(),
            allowed_methods: vec!["*".to_string()],
            allowed_paths: vec!["/v1/*".to_string()],
            inject_headers: Default::default(),
        };
        rule.inject_headers.insert(
            "x-api-key".to_string(),
            "${ORE_SECRET_ANTHROPIC}".to_string(),
        );
        rule.inject_headers
            .insert("anthropic-version".to_string(), "2023-06-01".to_string());
        manifest.network.rules.push(rule);
        manifest.network.rules.push(NetworkRule {
            domain: "example.com".to_string(),
            allowed_methods: vec!["GET".to_string()],
            allowed_paths: vec!["*".to_string()],
            inject_headers: Default::default(),
        });

        let text = toml::to_string_pretty(&manifest).unwrap();
        let parsed: AppManifest = toml::from_str(&text).unwrap();
        assert_eq!(parsed, manifest, "{}", text);
        assert!(parsed.validate().is_ok());
        // Rules without credentials don't grow an empty inject_headers table.
        assert_eq!(text.matches("inject_headers").count(), 1, "{}", text);
    }
}
