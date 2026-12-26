//! Configuration is eligibility to attempt a request, not a prepared runtime.
//! Catalogs and selection use cached credential metadata; HTTP admission checks
//! the supplied key and the transport's already-validated destination instead.
use crate::http_transport::{Access, Endpoint};
use crate::model_platform::{ModelReadiness, ModelReadinessState as State};
use crate::settings::{self, AppSettings, PostProcessProvider};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;

#[derive(Clone, Serialize, Deserialize, Type)]
pub struct PostProcessConfigurationInput {
    pub providers: Vec<PostProcessProvider>,
    pub models: HashMap<String, String>,
    pub api_key_status: HashMap<String, bool>,
    pub local_privacy_mode: bool,
}

#[derive(Serialize, Type)]
pub struct PostProcessProviderConfiguration {
    pub provider_id: String,
    pub model_id: String,
    pub default_model_id: String,
    pub builtin_system: bool,
    pub local_only: bool,
    pub requires_api_key: bool,
    pub missing_api_key: bool,
    pub can_list_models: bool,
    pub listing_issues: Vec<String>,
    pub can_select: bool,
    pub readiness: ModelReadiness,
}

fn model_from(models: &HashMap<String, String>, provider_id: &str) -> String {
    models
        .get(provider_id)
        .cloned()
        .unwrap_or_else(|| settings::default_model_for_provider(provider_id))
}

pub(crate) fn configured_model(settings: &AppSettings, provider_id: &str) -> String {
    model_from(&settings.post_process_models, provider_id)
}

/// Project cached UI configuration with the same rules as native selection.
/// This is advisory metadata; it cannot authorize execution or supply secrets.
pub(crate) fn project_configuration(
    input: &PostProcessConfigurationInput,
    apple_available: bool,
) -> Vec<PostProcessProviderConfiguration> {
    input
        .providers
        .iter()
        .map(|provider| {
            let model = model_from(&input.models, &provider.id);
            let eligibility = evaluate_properties(
                input.local_privacy_mode,
                input
                    .api_key_status
                    .get(&provider.id)
                    .copied()
                    .unwrap_or(false),
                provider,
                &model,
                apple_available,
            );
            PostProcessProviderConfiguration {
                provider_id: provider.id.clone(),
                model_id: model,
                default_model_id: settings::default_model_for_provider(&provider.id),
                builtin_system: provider.id == settings::APPLE_INTELLIGENCE_PROVIDER_ID,
                local_only: eligibility.local_only,
                requires_api_key: requires_api_key_at_destination(
                    &provider.id,
                    eligibility.local_only,
                ),
                missing_api_key: eligibility.missing_api_key,
                can_list_models: eligibility.listing_issues.is_empty(),
                can_select: eligibility.can_select(),
                listing_issues: eligibility.listing_issues,
                readiness: eligibility.readiness,
            }
        })
        .collect()
}

/// Local and intentionally anonymous custom endpoints retain their auth policy.
/// `local` comes from the parsed transport destination on the request path.
pub(crate) fn requires_api_key_at_destination(provider_id: &str, local: bool) -> bool {
    !local
        && !matches!(
            provider_id,
            settings::APPLE_INTELLIGENCE_PROVIDER_ID
                | settings::VOX_JOT_LOCAL_PROVIDER_ID
                | settings::OLLAMA_PROVIDER_ID
                | "lmstudio"
                | "custom"
        )
}

pub(crate) struct Eligibility {
    /// A model is configured. This does not assert remote weight residency.
    pub installed: bool,
    pub missing_api_key: bool,
    pub local_only: bool,
    pub readiness: ModelReadiness,
    pub listing_issues: Vec<String>,
}

impl Eligibility {
    pub(crate) fn can_select(&self) -> bool {
        matches!(self.readiness.state, State::Installed | State::Ready)
    }

    pub(crate) fn validate_selection(&self) -> Result<(), String> {
        if self.can_select() {
            Ok(())
        } else {
            Err(self.readiness.issues.join(" "))
        }
    }
}

/// No network, keychain, filesystem, runtime preparation or platform calls.
/// Apple availability is obtained once by the background catalog or explicit
/// selection caller, never inside a settings transaction or at app startup.
pub(crate) fn evaluate(
    settings: &AppSettings,
    provider: &PostProcessProvider,
    model: &str,
    apple_available: bool,
) -> Eligibility {
    evaluate_properties(
        settings.local_privacy_mode,
        settings
            .post_process_api_key_status
            .get(&provider.id)
            .copied()
            .unwrap_or(false),
        provider,
        model,
        apple_available,
    )
}

fn evaluate_properties(
    local_privacy_mode: bool,
    has_api_key: bool,
    provider: &PostProcessProvider,
    model: &str,
    apple_available: bool,
) -> Eligibility {
    let apple = provider.id == settings::APPLE_INTELLIGENCE_PROVIDER_ID;
    let owned = provider.id == settings::VOX_JOT_LOCAL_PROVIDER_ID;
    let endpoint = if apple || owned {
        None
    } else {
        Some(Endpoint::parse(
            &provider.base_url,
            Access::SelectedProvider,
        ))
    };
    let local_only = apple
        || owned
        || endpoint
            .as_ref()
            .is_some_and(|result| result.as_ref().is_ok_and(Endpoint::is_local));
    let installed = !model.trim().is_empty();
    let missing_api_key = requires_api_key_at_destination(&provider.id, local_only) && !has_api_key;
    let listing_issue = if local_privacy_mode && !local_only {
        Some("Local privacy mode requires a local post-processing provider.".into())
    } else if apple && !apple_available {
        Some("Requires a supported Mac with Apple Intelligence enabled and available.".into())
    } else if let Some(Err(error)) = endpoint {
        Some(error)
    } else if missing_api_key {
        Some(format!(
            "Add an API key for {} before using this model.",
            provider.label
        ))
    } else {
        None
    };
    let (state, issue) = if !installed {
        (
            State::Missing,
            Some("Select a model for this provider in Settings → Models & AI.".into()),
        )
    } else if let Some(issue) = &listing_issue {
        (State::Blocked, Some(issue.clone()))
    } else if apple {
        (State::Ready, None)
    } else {
        // Vox Jot Local's execution owner replaces this with its lease state.
        // External endpoints have no owned prepared-runtime evidence here.
        (State::Installed, None)
    };
    Eligibility {
        installed,
        missing_api_key,
        local_only,
        listing_issues: listing_issue.into_iter().collect(),
        readiness: ModelReadiness {
            state,
            active: false,
            issues: issue.into_iter().collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_is_eligible_before_model_selection_and_never_proves_readiness() {
        let input = PostProcessConfigurationInput {
            providers: vec![
                provider("custom", "https://example.invalid/v1"),
                provider("openai", "https://example.invalid/v1"),
            ],
            models: HashMap::new(),
            api_key_status: HashMap::from([("openai".into(), true)]),
            local_privacy_mode: false,
        };
        for row in project_configuration(&input, false) {
            assert!(row.can_list_models && !row.can_select);
            assert!(row.model_id.is_empty() && row.listing_issues.is_empty());
            assert_eq!(row.readiness.state, State::Missing);
            assert!(!row.readiness.active);
        }
    }

    #[test]
    fn projected_privacy_rejects_lookalikes_userinfo_and_fragments() {
        for (endpoint, allowed) in [
            ("http://localhost:11434/v1", true),
            ("https://127.0.0.1:8080", true),
            ("http://[::1]:11434/v1", true),
            ("http://127.2.3.4", true),
            ("https://localhost.attacker.example", false),
            ("https://127.0.0.1.attacker.example", false),
            ("http://localhost@attacker.example", false),
            ("http://[::1]@attacker.example", false),
            ("file://localhost/v1", false),
            ("https://example.com", false),
            ("http://localhost:1234/#fragment", false),
            ("", false),
        ] {
            let input = PostProcessConfigurationInput {
                providers: vec![provider("custom", endpoint)],
                models: HashMap::new(),
                api_key_status: HashMap::new(),
                local_privacy_mode: true,
            };
            let row = project_configuration(&input, false).remove(0);
            assert_eq!(row.can_list_models, allowed, "{endpoint}");
        }
    }

    #[test]
    fn projected_configuration_and_listing_obey_credentials_endpoint_and_privacy() {
        let mut input = PostProcessConfigurationInput {
            providers: vec![provider("openai", "https://example.invalid/v1")],
            models: HashMap::from([("openai".into(), "model".into())]),
            api_key_status: HashMap::new(),
            local_privacy_mode: false,
        };
        let row = project_configuration(&input, false).remove(0);
        assert!(row.requires_api_key && row.missing_api_key);
        assert!(!row.can_list_models && !row.can_select);
        input.api_key_status.insert("openai".into(), true);
        let row = project_configuration(&input, false).remove(0);
        assert!(row.can_list_models && row.can_select);
        assert_eq!(row.readiness.state, State::Installed);
        input.local_privacy_mode = true;
        assert!(!project_configuration(&input, false)[0].can_list_models);
        input.providers[0].base_url = "http://127.0.0.1:1234/v1".into();
        input.api_key_status.clear();
        let row = project_configuration(&input, false).remove(0);
        assert!(row.local_only && row.can_list_models && !row.requires_api_key);
        input.providers[0].base_url = "not an endpoint".into();
        assert!(!project_configuration(&input, false)[0].can_list_models);
    }

    #[test]
    fn projected_builtin_recovery_comes_from_canonical_native_default() {
        let mut input = PostProcessConfigurationInput {
            providers: vec![provider(
                settings::APPLE_INTELLIGENCE_PROVIDER_ID,
                "apple-intelligence://local",
            )],
            models: HashMap::new(),
            api_key_status: HashMap::new(),
            local_privacy_mode: true,
        };
        let ready = project_configuration(&input, true).remove(0);
        assert!(
            ready.builtin_system && ready.local_only && ready.can_select && ready.can_list_models
        );
        assert_eq!(ready.model_id, ready.default_model_id);
        assert_eq!(ready.readiness.state, State::Ready);
        input
            .models
            .insert(settings::APPLE_INTELLIGENCE_PROVIDER_ID.into(), "".into());
        let empty = project_configuration(&input, true).remove(0);
        assert!(empty.model_id.is_empty() && !empty.default_model_id.is_empty());
        assert!(empty.can_list_models && !empty.can_select);
        let unsupported = project_configuration(&input, false).remove(0);
        assert!(!unsupported.can_list_models && !unsupported.can_select);
        assert!(!unsupported.listing_issues.is_empty());
    }

    fn provider(id: &str, endpoint: &str) -> PostProcessProvider {
        PostProcessProvider {
            id: id.into(),
            label: "Test provider".into(),
            base_url: endpoint.into(),
            allow_base_url_edit: true,
            models_endpoint: None,
            supports_structured_output: false,
        }
    }

    #[test]
    fn configured_external_service_is_selectable_but_not_ready_or_active() {
        let mut settings = settings::get_default_settings();
        settings
            .post_process_api_key_status
            .insert("openai".into(), true);
        let result = evaluate(
            &settings,
            &provider("openai", "https://example.invalid/v1"),
            "model",
            false,
        );
        assert!(result.installed && result.can_select());
        assert_eq!(result.readiness.state, State::Installed);
        assert!(!result.readiness.active);
        assert!(result.readiness.issues.is_empty());
    }

    #[test]
    fn missing_credentials_block_use_without_erasing_configuration() {
        let settings = settings::get_default_settings();
        let result = evaluate(
            &settings,
            &provider("openai", "https://example.invalid/v1"),
            "model",
            false,
        );
        assert!(result.installed && result.missing_api_key);
        assert!(!result.can_select());
        assert_eq!(result.readiness.state, State::Blocked);
        assert!(result.validate_selection().unwrap_err().contains("API key"));
    }

    #[test]
    fn missing_model_is_not_a_runnable_default_and_uses_one_default_lookup() {
        let mut settings = settings::get_default_settings();
        settings.post_process_models.remove("groq");
        assert_eq!(
            configured_model(&settings, "groq"),
            settings::default_model_for_provider("groq")
        );
        settings
            .post_process_models
            .insert("groq".into(), "".into());
        assert_eq!(configured_model(&settings, "groq"), "");
        let result = evaluate(
            &settings,
            &provider("custom", "http://localhost:1234/v1"),
            " ",
            false,
        );
        assert!(!result.installed && !result.can_select());
        assert_eq!(result.readiness.state, State::Missing);
        assert!(result
            .validate_selection()
            .unwrap_err()
            .contains("Select a model"));
    }

    #[test]
    fn transport_validation_and_privacy_block_invalid_configurations() {
        let mut settings = settings::get_default_settings();
        for endpoint in [
            "",
            "not a url",
            "file:///private/model",
            "https://user:password@example.invalid/v1",
            "https://example.invalid/v1#fragment",
        ] {
            let result = evaluate(&settings, &provider("custom", endpoint), "model", false);
            assert!(result.installed && !result.can_select());
            assert_eq!(result.readiness.state, State::Blocked);
            assert!(!result.readiness.issues.join(" ").contains("password"));
        }
        settings.local_privacy_mode = true;
        let cloud = evaluate(
            &settings,
            &provider("custom", "https://example.invalid/v1"),
            "model",
            false,
        );
        assert!(cloud.validate_selection().unwrap_err().contains("privacy"));
        let local = evaluate(
            &settings,
            &provider("openai", "http://127.0.0.1:1234/v1"),
            "model",
            false,
        );
        assert!(local.local_only && local.can_select() && !local.missing_api_key);
    }

    #[test]
    fn builtin_apple_readiness_comes_from_platform_capability_and_never_selection() {
        let settings = settings::get_default_settings();
        let apple = provider(
            settings::APPLE_INTELLIGENCE_PROVIDER_ID,
            "apple-intelligence://local",
        );
        for available in [false, true] {
            let result = evaluate(&settings, &apple, "system", available);
            assert!(result.installed && result.local_only && !result.missing_api_key);
            assert_eq!(result.can_select(), available);
            assert_eq!(
                result.readiness.state,
                if available {
                    State::Ready
                } else {
                    State::Blocked
                }
            );
            assert!(!result.readiness.active);
        }
        let owned = evaluate(
            &settings,
            &provider(
                settings::VOX_JOT_LOCAL_PROVIDER_ID,
                "vox-jot-local://llama.cpp",
            ),
            "model.gguf",
            false,
        );
        assert_eq!(owned.readiness.state, State::Installed);
    }

    #[test]
    fn credential_policy_preserves_anonymous_custom_and_local_endpoints() {
        for id in [
            settings::APPLE_INTELLIGENCE_PROVIDER_ID,
            settings::VOX_JOT_LOCAL_PROVIDER_ID,
            settings::OLLAMA_PROVIDER_ID,
            "lmstudio",
            "custom",
        ] {
            assert!(!requires_api_key_at_destination(id, false));
        }
        for id in ["openai", "anthropic", "groq", "unknown-api"] {
            assert!(requires_api_key_at_destination(id, false));
            assert!(!requires_api_key_at_destination(id, true));
        }
    }

    #[test]
    #[ignore = "opt-in concurrent metadata and request-admission timing diagnostic"]
    fn cached_policy_admission_timing_under_catalog_load() {
        use std::{hint::black_box, time::Instant};
        let mut settings = settings::get_default_settings();
        settings
            .post_process_api_key_status
            .insert("openai".into(), true);
        let provider = provider("openai", "https://example.invalid/v1");
        let mut admission = Vec::with_capacity(10_000);
        let mut catalog = Vec::with_capacity(10_000);
        std::thread::scope(|scope| {
            let workers = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        for _ in 0..10_000 {
                            assert!(evaluate(
                                black_box(&settings),
                                black_box(&provider),
                                "model",
                                false
                            )
                            .can_select());
                        }
                    })
                })
                .collect::<Vec<_>>();
            for _ in 0..10_000 {
                let start = Instant::now();
                assert!(requires_api_key_at_destination(
                    black_box("openai"),
                    black_box(false)
                ));
                admission.push(start.elapsed().as_nanos());
                let start = Instant::now();
                assert!(
                    evaluate(black_box(&settings), black_box(&provider), "model", false)
                        .can_select()
                );
                catalog.push(start.elapsed().as_nanos());
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        admission.sort_unstable();
        catalog.sort_unstable();
        println!(
            "debug concurrent metadata ns: admission p50={} p95={}; eligibility p50={} p95={}",
            admission[5000], admission[9500], catalog[5000], catalog[9500]
        );
    }
}
