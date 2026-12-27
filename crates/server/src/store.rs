//! `SQLite` storage. Samples are the source of truth; everything else can be recomputed.

use std::path::Path;

use edgepredict_core::{Event, FridgeConfig, RawSample, RawTemp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

/// The database could not do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// `SQLite` reported an error.
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A stored event could not be read or written.
    #[error("malformed event: {0}")]
    Event(#[from] serde_json::Error),
    /// The file was written by another version of this program.
    #[error("the database has schema version {found}, but this program needs {expected}")]
    Version {
        /// Version in the file.
        found: i64,
        /// Version that this program writes.
        expected: i64,
    },
}

const SCHEMA_VERSION: i64 = 1;
const SCHEMA: &str = "
    CREATE TABLE fridge (
        id      TEXT PRIMARY KEY,
        name    TEXT NOT NULL,
        limit_c REAL NOT NULL
    ) STRICT;
    -- Temperatures are in 1/16 °C, exactly as the sensors report them.
    CREATE TABLE sample (
        fridge TEXT NOT NULL REFERENCES fridge (id),
        at     INTEGER NOT NULL,
        air    INTEGER,
        probe  INTEGER,
        room   INTEGER,
        mains  INTEGER NOT NULL,
        PRIMARY KEY (fridge, at)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE event (
        id     INTEGER PRIMARY KEY,
        fridge TEXT NOT NULL REFERENCES fridge (id),
        at     INTEGER NOT NULL,
        body   TEXT NOT NULL
    ) STRICT;
    CREATE INDEX event_by_fridge ON event (fridge, id);
";

/// Average temperatures over a short period, for charts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HistoryPoint {
    /// Start of the period.
    pub at: u32,
    /// Air inside, °C.
    pub air: Option<f64>,
    /// Food probe, °C.
    pub probe: Option<f64>,
    /// Room, °C.
    pub room: Option<f64>,
    /// Whether mains power was present the whole time.
    pub mains: bool,
}

pub(crate) struct Store {
    db: Connection,
}

pub(crate) struct StoredFridge {
    pub id: String,
    pub name: String,
    pub config: FridgeConfig,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::prepare(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(db: Connection) -> Result<Self, StoreError> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Confirmed samples must survive a power cut: that is when they matter.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                let sql =
                    format!("BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;");
                db.execute_batch(&sql)?;
            }
            SCHEMA_VERSION => {}
            found => return Err(StoreError::Version { found, expected: SCHEMA_VERSION }),
        }
        Ok(Self { db })
    }

    pub fn fridges(&self) -> Result<Vec<StoredFridge>, StoreError> {
        let mut query = self.db.prepare("SELECT id, name, limit_c FROM fridge ORDER BY id")?;
        let rows = query.query_map([], |row| {
            Ok(StoredFridge {
                id: row.get(0)?,
                name: row.get(1)?,
                config: FridgeConfig { limit_c: row.get(2)? },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_fridge(&self, id: &str, name: &str, limit_c: f64) -> Result<(), StoreError> {
        self.db.execute(
            "INSERT INTO fridge (id, name, limit_c) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, limit_c = excluded.limit_c",
            params![id, name, limit_c],
        )?;
        Ok(())
    }

    /// Stores samples and the events they caused, all or nothing.
    pub fn append(
        &mut self,
        fridge: &str,
        samples: &[RawSample],
        events: &[Event],
    ) -> Result<(), StoreError> {
        let transaction = self.db.transaction()?;
        {
            let mut insert = transaction.prepare_cached(
                "INSERT INTO sample (fridge, at, air, probe, room, mains)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let raw = |temp: Option<RawTemp>| temp.map(|t| t.0);
            for s in samples {
                insert.execute(params![
                    fridge,
                    s.at,
                    raw(s.air),
                    raw(s.probe),
                    raw(s.room),
                    s.mains
                ])?;
            }
            let mut insert = transaction
                .prepare_cached("INSERT INTO event (fridge, at, body) VALUES (?1, ?2, ?3)")?;
            for event in events {
                insert.execute(params![fridge, event.at, serde_json::to_string(event)?])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Visits every sample taken at or after `from`, oldest first.
    pub fn for_each_sample(
        &self,
        fridge: &str,
        from: u32,
        mut visit: impl FnMut(&RawSample),
    ) -> Result<(), StoreError> {
        let mut query = self.db.prepare(
            "SELECT at, air, probe, room, mains FROM sample
             WHERE fridge = ?1 AND at >= ?2 ORDER BY at",
        )?;
        let mut rows = query.query(params![fridge, from])?;
        while let Some(row) = rows.next()? {
            visit(&sample(row)?);
        }
        Ok(())
    }

    pub fn last_sample_at(&self, fridge: &str) -> Result<Option<u32>, StoreError> {
        let sql = "SELECT at FROM sample WHERE fridge = ?1 ORDER BY at DESC LIMIT 1";
        Ok(self.db.query_row(sql, [fridge], |row| row.get(0)).optional()?)
    }

    /// Averages the samples since `from` over periods of `period` seconds.
    pub fn history(
        &self,
        fridge: &str,
        from: u32,
        period: u32,
    ) -> Result<Vec<HistoryPoint>, StoreError> {
        // 1360 = 85 °C in 1/16 °C: the reset value, which is not a measurement.
        let mut query = self.db.prepare(
            "SELECT at / ?3 * ?3, avg(nullif(air, 1360)) / 16, avg(nullif(probe, 1360)) / 16,
                    avg(nullif(room, 1360)) / 16, min(mains)
             FROM sample WHERE fridge = ?1 AND at >= ?2 GROUP BY at / ?3 ORDER BY at / ?3",
        )?;
        let rows = query.query_map(params![fridge, from, period.max(1)], |row| {
            Ok(HistoryPoint {
                at: row.get(0)?,
                air: row.get(1)?,
                probe: row.get(2)?,
                room: row.get(3)?,
                mains: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The latest events, newest first.
    pub fn events(&self, fridge: &str, limit: u32) -> Result<Vec<Event>, StoreError> {
        let mut query = self
            .db
            .prepare("SELECT body FROM event WHERE fridge = ?1 ORDER BY id DESC LIMIT ?2")?;
        let bodies = query.query_map(params![fridge, limit], |row| row.get::<_, String>(0))?;
        bodies.map(|body| Ok(serde_json::from_str(&body?)?)).collect()
    }
}

fn sample(row: &Row<'_>) -> rusqlite::Result<RawSample> {
    let temp = |column| Ok::<_, rusqlite::Error>(row.get::<_, Option<i16>>(column)?.map(RawTemp));
    Ok(RawSample {
        at: row.get(0)?,
        air: temp(1)?,
        probe: temp(2)?,
        room: temp(3)?,
        mains: row.get(4)?,
    })
}
