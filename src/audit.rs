//! Lightweight audit trail: who did what, when, and whether it succeeded.
//!
//! One compact row per interaction. Credentials (local keys, bearer tokens) are
//! never recorded — `detail` carries short metadata only (e.g. DP ids, changed
//! field names). Rows are clipped so a client-controlled value cannot inflate
//! the log.

use crate::db::Db;
use anyhow::{Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};

pub const ACTOR_AGENT: &str = "agent";
pub const ACTOR_ADMIN: &str = "admin";
pub const ACTOR_ANONYMOUS: &str = "anonymous";

pub const OUTCOME_OK: &str = "ok";
pub const OUTCOME_ERROR: &str = "error";

/// Upper bound so a huge `--limit` cannot materialise the whole, never-pruned
/// log into memory.
pub const MAX_LIST_LIMIT: u32 = 1000;

/// A new audit row to append.
pub struct NewEntry<'a> {
    pub actor_type: &'a str,
    pub actor: &'a str,
    pub action: &'a str,
    pub target: Option<&'a str>,
    pub outcome: &'a str,
    pub detail: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: String,
    pub actor_type: String,
    pub actor: String,
    pub action: String,
    pub target: Option<String>,
    pub outcome: String,
    pub detail: Option<String>,
}

/// Cap every stored string by character count so a row stays small regardless
/// of caller input.
fn clip(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Append an audit row. Returns the new row id.
///
/// `ts` is fixed-width UTC RFC3339 (microseconds, `Z` suffix) so `ts` strings
/// sort chronologically.
pub fn record(db: &Db, entry: &NewEntry<'_>) -> Result<i64> {
    let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let actor_type = clip(entry.actor_type, 16);
    let actor = clip(entry.actor, 64);
    let action = clip(entry.action, 64);
    let target = entry.target.map(|t| clip(t, 200));
    let outcome = clip(entry.outcome, 16);
    let detail = entry.detail.map(|d| clip(d, 200));
    db.with(|c| {
        c.execute(
            "INSERT INTO audit_log(ts, actor_type, actor, action, target, outcome, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![ts, actor_type, actor, action, target, outcome, detail],
        )?;
        Ok(c.last_insert_rowid())
    })
}

/// Read audit rows, newest first. `limit` is capped at [`MAX_LIST_LIMIT`].
pub fn list(db: &Db, limit: u32) -> Result<Vec<AuditEntry>> {
    let limit = limit.min(MAX_LIST_LIMIT);
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT id, ts, actor_type, actor, action, target, outcome, detail
             FROM audit_log
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit], |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    actor_type: r.get(2)?,
                    actor: r.get(3)?,
                    action: r.get(4)?,
                    target: r.get(5)?,
                    outcome: r.get(6)?,
                    detail: r.get(7)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .context("read audit log")
}
