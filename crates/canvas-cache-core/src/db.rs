use crate::{diff::Entry, Route};
use anyhow::{ensure, Result};
use parking_lot::{Mutex, RwLock};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy)]
pub struct Limits {
    pub ui: u64,
    pub api: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            ui: 250 * 1024 * 1024,
            api: 100 * 1024 * 1024,
        }
    }
}
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub ui_bytes: u64,
    pub saved_pages: u64,
    pub api_bytes: u64,
    pub active: Option<String>,
    pub pending: Option<String>,
    pub smart: bool,
    pub hits: u64,
    pub misses: u64,
    pub last_hit_us: u64,
}
// Retain hot HTML and immutable asset buffers. Each lookup still checks the SQLite row and
// its hash. Evictions, overwrites and external changes therefore take effect immediately.
#[derive(Default)]
struct Buffers {
    items: HashMap<String, (bytes::Bytes, String, i64)>,
    size: usize,
}
impl Buffers {
    fn remember(&mut self, key: &str, data: bytes::Bytes, digest: &str) {
        const MAX: usize = 16 * 1024 * 1024;
        if data.is_empty() || data.len() > MAX {
            return;
        }
        if let Some((old, _, _)) = self.items.remove(key) {
            self.size -= old.len();
        }
        while self.size + data.len() > MAX {
            let Some(k) = self
                .items
                .iter()
                .min_by_key(|i| i.1 .2)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _, _)) = self.items.remove(&k) {
                self.size -= old.len();
            }
        }
        self.size += data.len();
        self.items
            .insert(key.to_string(), (data, digest.to_owned(), now()));
    }
}
#[derive(Default, Clone, serde::Deserialize, Serialize)]
struct Binding {
    account: String,
    sessions: Vec<String>,
}
pub struct Archive {
    binding: RwLock<Binding>,
    buffers: Mutex<Buffers>,
    reader: Mutex<Connection>,
    writer: Mutex<Connection>,
    limits: Limits,
    touches: Mutex<HashMap<String, i64>>,
    generation: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    last_hit: AtomicU64,
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64
}
fn meta(c: &Connection, k: &str) -> Result<Option<String>> {
    Ok(
        c.query_row("SELECT value FROM meta WHERE key=?1", [k], |r| r.get(0))
            .optional()?,
    )
}
fn set(c: &Connection, k: &str, v: &str) -> Result<()> {
    c.execute("INSERT OR REPLACE INTO meta VALUES(?1,?2)", [k, v])?;
    Ok(())
}
fn total(c: &Connection, ui: bool) -> Result<u64> {
    Ok(c.query_row(
        "SELECT COALESCE(SUM(byte_size),0) FROM entries WHERE (tier IN ('ui_html','ui_asset'))=?1",
        [ui],
        |r| r.get(0),
    )?)
}
impl Archive {
    pub fn open(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let mut writer = Connection::open(path.as_ref())?;
        writer.busy_timeout(Duration::from_secs(4))?;
        writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA mmap_size=268435456;
 CREATE TABLE IF NOT EXISTS entries(
 cache_key TEXT PRIMARY KEY,tier TEXT NOT NULL CHECK(tier IN ('ui_html','ui_asset','api_rest','api_graphql')),
 url TEXT NOT NULL,course_id TEXT,status INTEGER NOT NULL,content_type TEXT NOT NULL,headers_json TEXT NOT NULL,
 body BLOB NOT NULL,body_hash TEXT NOT NULL,ui_version TEXT,byte_size INTEGER NOT NULL,saved_at INTEGER NOT NULL,last_accessed_at INTEGER NOT NULL);
 CREATE INDEX IF NOT EXISTS by_course ON entries(course_id);
 CREATE INDEX IF NOT EXISTS by_usage ON entries(tier,byte_size);
 CREATE INDEX IF NOT EXISTS lru ON entries(last_accessed_at);
 CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);")?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::evict(&tx, true, limits.ui)?;
        Self::evict(&tx, false, limits.api)?;
        tx.commit()?;
        let reader = Connection::open(path)?;
        reader.busy_timeout(Duration::ZERO)?;
        reader.execute_batch("PRAGMA query_only=ON; PRAGMA mmap_size=268435456;")?;
        // Open the WAL snapshot and load the schema before any worker writes.
        reader
            .query_row("SELECT 1 FROM entries LIMIT 1", [], |_| Ok(()))
            .optional()?;
        Ok(Self {
            binding: RwLock::new(
                meta(&reader, "binding")?
                    .and_then(|v| serde_json::from_str(&v).ok())
                    .unwrap_or_default(),
            ),
            buffers: Mutex::default(),
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            limits,
            touches: Mutex::default(),
            generation: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            last_hit: AtomicU64::new(0),
        })
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }
    // Called during a gesture. Contention must leave the original link alone.
    pub(crate) fn has_reading(&self, key: &str) -> bool {
        self.reader.try_lock().is_some_and(|db| {
            db.query_row(
                "SELECT 1 FROM entries WHERE cache_key=?1 AND tier='ui_html' AND status=200",
                [key],
                |_| Ok(()),
            )
            .is_ok()
        })
    }
    pub fn get(&self, key: &str) -> Result<Option<Entry>> {
        let start = std::time::Instant::now();
        let cached = self.buffers.lock().items.get(key).cloned();
        let row = {
            let db = self.reader.lock();
            let mut stmt=db.prepare_cached("SELECT headers_json, CASE WHEN tier IN ('ui_asset','ui_html') AND body_hash=?2 THEN NULL ELSE body END,body_hash,ui_version,tier FROM entries WHERE cache_key=?1")?;
            stmt.query_row(params![key, cached.as_ref().map(|c| &c.1)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .optional()?
        };
        if let Some((json, blob, digest, version, tier)) = row {
            let body = match blob {
                Some(v) => bytes::Bytes::from(v),
                None => cached.ok_or_else(|| anyhow::anyhow!("missing buffer"))?.0,
            };
            if tier == "ui_html" || (tier == "ui_asset" && body.len() >= 128 * 1024) {
                self.buffers.lock().remember(key, body.clone(), &digest);
            }
            let headers = serde_json::from_str(&json)?;
            self.touches.lock().insert(key.to_owned(), now());
            self.hits.fetch_add(1, Relaxed);
            let us = start.elapsed().as_micros() as u64;
            self.last_hit.store(us, Relaxed);
            tracing::debug!(lookup_us = us, "archive hit");
            Ok(Some(Entry {
                headers,
                body,
                digest,
                version,
            }))
        } else {
            self.misses.fetch_add(1, Relaxed);
            Ok(None)
        }
    }
    pub(crate) fn account(&self, session: &str) -> Option<String> {
        let b = self.binding.read();
        b.sessions
            .iter()
            .any(|s| s == session)
            .then(|| b.account.clone())
    }
    // Hashes only. A new browser cookie cannot select an account on its own.
    pub(crate) fn bind(
        &self,
        epoch: u64,
        account: &str,
        session: &str,
        refreshed: Option<&str>,
    ) -> Result<u64> {
        let mut w = self.writer.lock();
        ensure!(epoch == self.generation(), "invalidated");
        let mut b = self.binding.write();
        let switching = !b.account.is_empty() && b.account != account;
        let mut next = if switching {
            Binding::default()
        } else {
            b.clone()
        };
        next.account = account.into();
        for key in std::iter::once(session).chain(refreshed) {
            if !next.sessions.iter().any(|s| s == key) {
                next.sessions.push(key.to_owned());
            }
        }
        if next.sessions.len() > 16 {
            next.sessions.drain(..next.sessions.len() - 16);
        }
        if next.sessions == b.sessions && !switching {
            return Ok(epoch);
        }
        let tx = w.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if switching {
            self.generation
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            *self.buffers.lock() = Buffers::default();
            self.touches.lock().clear();
            tx.execute("DELETE FROM entries", [])?;
            tx.execute(
                "DELETE FROM meta WHERE key IN ('active_ui_version','pending_ui_version')",
                [],
            )?;
        } else if !b.sessions.iter().any(|s| s == session) {
            // Promote only rows that were fetched with this exact live session.
            let prefix = format!("{session}:");
            tx.execute("UPDATE OR IGNORE entries SET cache_key=?1 || substr(cache_key,length(?2)+1) WHERE cache_key GLOB ?3",
                params![format!("{account}:"),prefix,format!("{prefix}*")])?;
            tx.execute(
                "DELETE FROM entries WHERE cache_key GLOB ?1",
                [format!("{prefix}*")],
            )?;
        }
        set(&tx, "binding", &serde_json::to_string(&next)?)?;
        tx.commit()?;
        *b = next;
        Ok(self.generation())
    }
    fn evict(tx: &Transaction<'_>, ui: bool, budget: u64) -> Result<()> {
        // Durable HTML is outside the asset/API LRU budgets.
        let mut size = if ui {
            tx.query_row(
                "SELECT COALESCE(SUM(byte_size),0) FROM entries WHERE tier='ui_asset'",
                [],
                |r| r.get::<_, u64>(0),
            )?
        } else {
            total(tx, false)?
        };
        if size <= budget {
            return Ok(());
        }
        let mut stmt=tx.prepare("SELECT cache_key,byte_size FROM entries WHERE tier!='ui_html' AND (tier='ui_asset')=?1 ORDER BY last_accessed_at,rowid")?;
        let mut remove = vec![];
        let mut rows = stmt.query([ui])?;
        while let Some(row) = rows.next()? {
            remove.push(row.get::<_, String>(0)?);
            size -= row.get::<_, u64>(1)?;
            if size <= budget {
                break;
            }
        }
        drop(rows);
        for k in remove {
            tx.execute("DELETE FROM entries WHERE cache_key=?1", [k])?;
        }
        Ok(())
    }
    fn flush(&self, tx: &Transaction<'_>) -> Result<()> {
        let touches = std::mem::take(&mut *self.touches.lock());
        let mut stmt = tx.prepare_cached(
            "UPDATE entries SET last_accessed_at=max(last_accessed_at,?1) WHERE cache_key=?2",
        )?;
        for (k, t) in touches {
            stmt.execute(params![t, k])?;
        }
        Ok(())
    }
    pub fn flush_accesses(&self) -> Result<()> {
        let mut w = self.writer.lock();
        let tx = w.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.flush(&tx)?;
        tx.commit()?;
        Ok(())
    }
    pub fn put(&self, epoch: u64, key: &str, route: &Route, entry: &Entry) -> Result<bool> {
        let ui = route.tier.ui();
        let budget = if ui { self.limits.ui } else { self.limits.api };
        ensure!(
            route.tier == crate::Tier::UiHtml || entry.body.len() as u64 <= budget,
            "entry exceeds tier budget"
        );
        let mut w = self.writer.lock();
        ensure!(epoch == self.generation(), "invalidated request");
        let tx = w.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT body_hash,headers_json FROM entries WHERE cache_key=?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let changed = old.as_ref().is_some_and(|(digest, h)| {
            digest != &entry.digest
                || serde_json::from_str::<crate::Headers>(h)
                    .ok()
                    .and_then(|h| h.get("link").cloned())
                    != entry.headers.get("link").cloned()
        });
        self.flush(&tx)?;
        let t = now();
        if let Some(version) = &entry.version {
            if meta(&tx, "active_ui_version")?.is_none() {
                set(&tx, "active_ui_version", version)?
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO entries VALUES(?1,?2,?3,?4,200,?5,?6,?7,?8,?9,?10,?11,?11)",
            params![
                key,
                route.tier.name(),
                route.url(),
                route.course,
                entry.headers["content-type"],
                serde_json::to_string(&entry.headers)?,
                entry.body.as_ref(),
                entry.digest,
                entry.version,
                entry.body.len(),
                t
            ],
        )?;
        Self::evict(&tx, ui, budget)?;
        tx.commit()?;
        Ok(changed)
    }
    pub fn pending(&self, epoch: u64, v: &str) -> Result<()> {
        let w = self.writer.lock();
        ensure!(epoch == self.generation(), "invalidated request");
        set(&w, "pending_ui_version", v)
    }
    pub fn stats(&self) -> Result<Stats> {
        let c = self.reader.lock();
        Ok(Stats {
            ui_bytes: total(&c, true)?,
            saved_pages: c.query_row(
                "SELECT COUNT(*) FROM entries WHERE tier='ui_html'",
                [],
                |row| row.get(0),
            )?,
            api_bytes: total(&c, false)?,
            active: meta(&c, "active_ui_version")?,
            pending: meta(&c, "pending_ui_version")?,
            smart: meta(&c, "settings_json")?.as_deref() == Some(r#"{"smart":true}"#),
            hits: self.hits.load(Relaxed),
            misses: self.misses.load(Relaxed),
            last_hit_us: self.last_hit.load(Relaxed),
        })
    }
    pub fn set_smart(&self, smart: bool) -> Result<()> {
        set(
            &self.writer.lock(),
            "settings_json",
            &serde_json::json!({"smart":smart}).to_string(),
        )
    }
    fn invalidate(&self, sql: &str, course: Option<&str>, ui: bool, reset: bool) -> Result<()> {
        let mut w = self.writer.lock();
        let tx = w.transaction_with_behavior(TransactionBehavior::Immediate)?;
        *self.buffers.lock() = Buffers::default();
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.flush(&tx)?;
        if let Some(course) = course {
            tx.execute(sql, [course])?;
        } else {
            tx.execute(sql, [])?;
        }
        if reset {
            *self.binding.write() = Binding::default();
            tx.execute("DELETE FROM meta WHERE key='binding'", [])?;
        }
        if ui {
            tx.execute(
                "DELETE FROM meta WHERE key IN ('active_ui_version','pending_ui_version')",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn clear_course(&self, id: &str) -> Result<()> {
        // GraphQL might identify a course by opaque global IDs. Drop unscoped queries too.
        self.invalidate(
            "DELETE FROM entries WHERE course_id=?1 OR (tier='api_graphql' AND course_id IS NULL)",
            Some(id),
            false,
            false,
        )
    }
    pub fn clear_api(&self) -> Result<()> {
        self.invalidate(
            "DELETE FROM entries WHERE tier IN ('api_rest','api_graphql')",
            None,
            false,
            false,
        )
    }
    pub fn clear_ui(&self) -> Result<()> {
        self.invalidate(
            "DELETE FROM entries WHERE tier IN ('ui_html','ui_asset')",
            None,
            true,
            false,
        )
    }
    pub fn clear_all(&self) -> Result<()> {
        self.invalidate("DELETE FROM entries", None, true, true)
    }
    pub fn activate_update(&self) -> Result<()> {
        let mut w = self.writer.lock();
        let tx = w.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let v = meta(&tx, "pending_ui_version")?
            .ok_or_else(|| anyhow::anyhow!("no pending version"))?;
        *self.buffers.lock() = Buffers::default();
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        tx.execute(
            "DELETE FROM entries WHERE tier IN ('ui_html','ui_asset')",
            [],
        )?;
        set(&tx, "active_ui_version", &v)?;
        tx.execute("DELETE FROM meta WHERE key='pending_ui_version'", [])?;
        tx.commit()?;
        Ok(())
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        let _ = self.flush_accesses();
    }
}

impl Archive {
    pub fn accounts(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let c = self.reader.lock();
        let mut s = c.prepare("SELECT substr(key,9),value FROM meta WHERE key LIKE 'account:%'")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn account_label(&self, id: &str, name: Option<&str>) -> Result<()> {
        let c = self.writer.lock();
        let key = format!("account:{id}");
        if let Some(name) = name {
            set(&c, &key, name)?;
        } else {
            c.execute("DELETE FROM meta WHERE key=?1", [key])?;
        }
        Ok(())
    }
}
