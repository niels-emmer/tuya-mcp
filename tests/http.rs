// Integration tests for token verification and the auth failure rate limiter.

use std::time::Duration;
use tuya_mcp::auth::{RateLimiter, bearer_from_header, verify_token};

#[test]
fn verify_token_matches_exactly() {
    assert!(verify_token("s3cret-token", "s3cret-token"));
    assert!(!verify_token("s3cret-token", "s3cret-toke"));
    assert!(!verify_token("s3cret-token", "s3cret-token "));
    assert!(!verify_token("s3cret-token", "other-token"));
    assert!(!verify_token("", ""));
    assert!(!verify_token("s3cret-token", ""));
    assert!(!verify_token("", "s3cret-token"));
}

#[test]
fn bearer_header_parsing() {
    assert_eq!(bearer_from_header("Bearer abc"), Some("abc"));
    assert_eq!(bearer_from_header("bearer abc"), Some("abc"));
    assert_eq!(bearer_from_header("Bearer  abc  "), Some("abc"));
    assert_eq!(bearer_from_header("Basic abc"), None);
    assert_eq!(bearer_from_header("Bearer"), None);
    assert_eq!(bearer_from_header("Bearer "), None);
    assert_eq!(bearer_from_header(""), None);
}

#[test]
fn rate_limiter_blocks_after_limit() {
    let limiter = RateLimiter::new(3);
    assert!(!limiter.is_blocked("1.2.3.4"));
    for _ in 0..3 {
        limiter.record_failure("1.2.3.4");
    }
    assert!(limiter.is_blocked("1.2.3.4"));
    assert!(!limiter.is_blocked("5.6.7.8"));
}

#[test]
fn rate_limiter_success_resets_counter() {
    let limiter = RateLimiter::new(2);
    limiter.record_failure("1.2.3.4");
    limiter.record_failure("1.2.3.4");
    assert!(limiter.is_blocked("1.2.3.4"));
    limiter.record_success("1.2.3.4");
    assert!(!limiter.is_blocked("1.2.3.4"));
}

#[test]
fn rate_limiter_window_expires() {
    let limiter = RateLimiter::with_window(1, Duration::from_millis(50));
    limiter.record_failure("1.2.3.4");
    assert!(limiter.is_blocked("1.2.3.4"));
    std::thread::sleep(Duration::from_millis(80));
    assert!(!limiter.is_blocked("1.2.3.4"));
}

#[test]
fn rate_limiter_counts_per_ip() {
    let limiter = RateLimiter::new(2);
    limiter.record_failure("a");
    limiter.record_failure("b");
    limiter.record_failure("b");
    assert!(!limiter.is_blocked("a"));
    assert!(limiter.is_blocked("b"));
}

#[test]
fn rate_limiter_map_is_bounded() {
    let limiter = RateLimiter::new(5);
    for i in 0..5000u32 {
        limiter.record_failure(&format!("10.0.{}.{}", i / 256, i % 256));
    }
    assert!(
        limiter.tracked_len() <= 4096,
        "failure map grew past its cap: {}",
        limiter.tracked_len()
    );
    // The limiter still works after the cap kicked in.
    for _ in 0..5 {
        limiter.record_failure("192.168.1.9");
    }
    assert!(limiter.is_blocked("192.168.1.9"));
}
