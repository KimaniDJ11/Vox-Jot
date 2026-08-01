use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use sentry::ClientInitGuard;
use tauri::AppHandle;

static CRASH_REPORTING_ENABLED: AtomicBool = AtomicBool::new(false);
static USAGE_ANALYTICS_ENABLED: AtomicBool = AtomicBool::new(false);
static FIRST_DICTATION_REPORTED: AtomicBool = AtomicBool::new(false);
static SENTRY_GUARD: OnceLock<ClientInitGuard> = OnceLock::new();

const COMPILED_DSN: Option<&str> = option_env!("SENTRY_DSN");
const WEEK_ONE_RETENTION_DAYS: i64 = 7;

pub fn set_crash_reporting_enabled(enabled: bool) {
    CRASH_REPORTING_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn set_usage_analytics_enabled(enabled: bool) {
    USAGE_ANALYTICS_ENABLED.store(enabled, Ordering::SeqCst);
}

fn capture_usage_event(event: &'static str) -> bool {
    if !USAGE_ANALYTICS_ENABLED.load(Ordering::SeqCst) {
        return false;
    }

    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };

    client
        .post("https://voxjot-launch-metrics.wpskbj7prw.workers.dev/app-event")
        .header("X-Vox-Jot-Metrics", "1")
        .json(&serde_json::json!({ "event": event }))
        .send()
        .is_ok_and(|response| response.status().is_success())
}

pub fn track_usage_event(event: &'static str) {
    if !matches!(event, "analytics_enabled" | "app_launch") {
        log::warn!("Ignored unknown usage metric: {event}");
        return;
    }
    std::thread::spawn(move || capture_usage_event(event));
}

fn current_utc_day() -> i64 {
    chrono::Utc::now().timestamp().div_euclid(86_400)
}

fn week_one_retention_due(
    first_dictation_day: Option<i64>,
    week_one_reported: bool,
    today: i64,
) -> bool {
    !week_one_reported
        && first_dictation_day
            .is_some_and(|first_day| today.saturating_sub(first_day) >= WEEK_ONE_RETENTION_DAYS)
}

pub fn track_app_launch(app: &AppHandle) {
    if !USAGE_ANALYTICS_ENABLED.load(Ordering::SeqCst) {
        return;
    }

    let app = app.clone();
    std::thread::spawn(move || {
        capture_usage_event("app_launch");

        let mut settings = crate::settings::get_settings(&app);
        if !week_one_retention_due(
            settings.usage_analytics_first_dictation_day,
            settings.usage_analytics_week_one_reported,
            current_utc_day(),
        ) {
            return;
        }

        if capture_usage_event("retained_week_1") {
            settings.usage_analytics_week_one_reported = true;
            crate::settings::write_settings(&app, settings);
        }
    });
}

pub fn track_first_dictation_success(app: &AppHandle) {
    if !USAGE_ANALYTICS_ENABLED.load(Ordering::SeqCst)
        || FIRST_DICTATION_REPORTED.swap(true, Ordering::SeqCst)
    {
        return;
    }

    let app = app.clone();
    std::thread::spawn(move || {
        capture_usage_event("first_dictation_success");

        let mut settings = crate::settings::get_settings(&app);
        if settings.usage_analytics_first_dictation_day.is_none() {
            settings.usage_analytics_first_dictation_day = Some(current_utc_day());
            crate::settings::write_settings(&app, settings);
        }
    });
}

pub fn init() {
    let Some(dsn) = COMPILED_DSN else {
        log::debug!("Sentry not initialised: SENTRY_DSN was not set at build time");
        return;
    };
    if dsn.trim().is_empty() {
        log::debug!("Sentry not initialised: SENTRY_DSN was empty");
        return;
    }

    let guard = sentry::init((
        dsn,
        sentry::ClientOptions {
            release: sentry::release_name!(),
            send_default_pii: false,
            attach_stacktrace: true,
            auto_session_tracking: false,
            before_send: Some(Arc::new(|event| {
                if CRASH_REPORTING_ENABLED.load(Ordering::SeqCst) {
                    Some(event)
                } else {
                    None
                }
            })),
            before_breadcrumb: Some(Arc::new(|crumb| {
                if CRASH_REPORTING_ENABLED.load(Ordering::SeqCst) {
                    Some(crumb)
                } else {
                    None
                }
            })),
            ..Default::default()
        },
    ));

    if SENTRY_GUARD.set(guard).is_err() {
        log::warn!("Sentry init called twice; second call ignored");
    } else {
        log::info!("Sentry initialised; crash reports gated on user opt-in");
    }
}

#[cfg(test)]
mod tests {
    use super::week_one_retention_due;

    #[test]
    fn week_one_retention_requires_a_first_dictation() {
        assert!(!week_one_retention_due(None, false, 100));
    }

    #[test]
    fn week_one_retention_waits_for_seven_utc_days() {
        assert!(!week_one_retention_due(Some(100), false, 106));
        assert!(week_one_retention_due(Some(100), false, 107));
    }

    #[test]
    fn week_one_retention_is_emitted_only_once() {
        assert!(!week_one_retention_due(Some(100), true, 200));
    }
}
