use super::*;
use crate::config::Config;
use serde_json::json;

#[test]
fn disabled_mcp_rejects_even_read_only_tools_and_logs_audit() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let cfg = Config::default();
    assert!(!cfg.mcp.enabled);

    let engine = ControlEngine::new(cfg_path, dir.path().to_path_buf());
    let err = engine
        .call("test-client", "config.get", &json!({}), &cfg, &NoLiveBridge)
        .unwrap_err();
    assert!(err.to_string().contains("disabled"));

    let (count, valid) = audit::verify_chain(dir.path()).unwrap();
    assert_eq!(count, 1);
    assert!(valid);
}

#[test]
fn scopes_and_elevation_guard_block_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = Config::default();
    cfg.mcp.enabled = true;

    let engine = ControlEngine::new(cfg_path, dir.path().to_path_buf());
    let err = engine
        .call(
            "test-client",
            "config.patch",
            &json!({"patch": {"sample_ms": 250}}),
            &cfg,
            &NoLiveBridge,
        )
        .unwrap_err();
    assert!(err.to_string().contains("T2"));

    assert!(policy::check_elevation_guard(Tier::T0, true).is_ok());
    assert!(policy::check_elevation_guard(Tier::T1, true).is_err());
    assert!(policy::check_elevation_guard(Tier::T2, true).is_err());
    assert!(policy::check_elevation_guard(Tier::T3, true).is_err());
}

#[test]
fn path_traversal_and_missing_confirm_tokens_are_rejected() {
    assert!(policy::validate_capture_id("../secret").is_err());
    assert!(policy::validate_capture_id("a/b").is_err());
    assert!(policy::validate_capture_id("a\\b").is_err());
    assert!(policy::validate_capture_id("cap_1234").is_ok());

    assert!(policy::require_confirm_token(&json!({}), "DELETE").is_err());
    assert!(policy::require_confirm_token(&json!({"confirm": "NO"}), "DELETE").is_err());
    assert!(policy::require_confirm_token(&json!({"confirm": "DELETE"}), "DELETE").is_ok());
}

#[test]
fn config_patch_refuses_self_modifying_mcp_block_and_respects_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = Config::default();
    cfg.mcp.enabled = true;
    cfg.mcp.scopes.configure = true;
    std::fs::write(&cfg_path, toml::to_string_pretty(&cfg).unwrap()).unwrap();

    let engine = ControlEngine::new(cfg_path.clone(), dir.path().to_path_buf());
    let dry = engine
        .call_with_elevation(
            "test-client",
            "config.patch",
            &json!({"patch": {"sample_ms": 250}}),
            &cfg,
            &NoLiveBridge,
            false,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.data["applied"], json!(false));

    let err = engine
        .call_with_elevation(
            "test-client",
            "config.patch",
            &json!({"patch": {"mcp": {"enabled": true}}, "dryRun": false}),
            &cfg,
            &NoLiveBridge,
            false,
        )
        .unwrap_err();
    assert!(err.to_string().contains("mcp"));
}

#[test]
fn rate_limiter_enforces_weighted_budget() {
    let limiter = policy::RateLimiter::new(std::time::Duration::from_secs(60), 10);
    assert!(limiter.allow(6));
    assert!(!limiter.allow(6));
    assert!(limiter.allow(4));
}

#[test]
fn audit_hash_chain_detects_tampering() {
    let dir = tempfile::tempdir().unwrap();
    audit::append(
        dir.path(),
        "c1",
        "status.get",
        Tier::T0,
        audit::AuditOutcome::Allowed,
        5,
        "{}".into(),
        None,
    )
    .unwrap();
    audit::append(
        dir.path(),
        "c1",
        "config.get",
        Tier::T0,
        audit::AuditOutcome::Allowed,
        3,
        "{}".into(),
        None,
    )
    .unwrap();
    assert_eq!(audit::verify_chain(dir.path()).unwrap(), (2, true));

    let path = audit::audit_path(dir.path());
    let tampered = std::fs::read_to_string(&path)
        .unwrap()
        .replace("status.get", "status.evil");
    std::fs::write(&path, tampered).unwrap();
    assert!(!audit::verify_chain(dir.path()).unwrap().1);
}
