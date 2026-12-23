use crate::identity::identity_key;
use crate::model::{Attributes, Category, Observation};
use crate::validate::Quality;
use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA_VERSION: i64 = 2;

const SCHEMA_V2: &str = "
CREATE TABLE IF NOT EXISTS favorites (
    listing_id INTEGER PRIMARY KEY,
    added_at   INTEGER NOT NULL
);
";

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS listings (
    listing_id    INTEGER PRIMARY KEY,
    category      TEXT    NOT NULL,
    identity      TEXT    NOT NULL,
    title         TEXT    NOT NULL,
    attributes    TEXT    NOT NULL,
    price         INTEGER NOT NULL,
    first_seen    INTEGER NOT NULL,
    last_seen     INTEGER NOT NULL,
    expires_at    INTEGER,
    quality       TEXT    NOT NULL,
    reasons       TEXT    NOT NULL DEFAULT '',
    excluded      INTEGER NOT NULL DEFAULT 0,
    manual_price  INTEGER NOT NULL DEFAULT 0,
    manual_fields INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_listings_identity ON listings (identity, last_seen);
CREATE TABLE IF NOT EXISTS price_history (
    listing_id INTEGER NOT NULL,
    price      INTEGER NOT NULL,
    seen_at    INTEGER NOT NULL,
    PRIMARY KEY (listing_id, seen_at)
);
";

const COLS: &str = "listing_id, category, identity, title, attributes, price, first_seen, \
                    last_seen, expires_at, quality, reasons, excluded, manual_price, manual_fields";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upsert {
    Inserted,
    Updated,
    PriceChanged,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredListing {
    pub listing_id: u64,
    pub category: Category,
    pub identity: String,
    pub title: String,
    pub attributes: Attributes,
    pub price: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub expires_at: Option<i64>,
    pub quality: String,
    pub reasons: String,
    pub excluded: bool,
    pub manual_price: bool,
    pub manual_fields: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewItem {
    pub listing_id: u64,
    pub title: String,
    pub price: u64,
    pub reasons: String,
}

pub struct Store {
    conn: Connection,
}

fn row_to_stored(r: &rusqlite::Row) -> rusqlite::Result<StoredListing> {
    let category: String = r.get(1)?;
    let attrs_json: String = r.get(4)?;
    let attributes: Attributes = serde_json::from_str(&attrs_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(StoredListing {
        listing_id: r.get::<_, i64>(0)? as u64,
        category: Category::parse(&category).ok_or(rusqlite::Error::InvalidQuery)?,
        identity: r.get(2)?,
        title: r.get(3)?,
        attributes,
        price: r.get::<_, i64>(5)? as u64,
        first_seen: r.get(6)?,
        last_seen: r.get(7)?,
        expires_at: r.get(8)?,
        quality: r.get(9)?,
        reasons: r.get(10)?,
        excluded: r.get::<_, i64>(11)? != 0,
        manual_price: r.get::<_, i64>(12)? != 0,
        manual_fields: r.get::<_, i64>(13)? != 0,
    })
}

impl Store {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(SCHEMA_V1)?;
            conn.pragma_update(None, "user_version", 1)?;
        }
        if version < 2 {
            conn.execute_batch(SCHEMA_V2)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        // Окно GUI читает, пока поток сканирования пишет: ждём блокировку, а не падаем.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self { conn })
    }

    pub fn count(&self) -> rusqlite::Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM listings", [], |r| r.get(0))
    }

    pub fn get(&self, listing_id: u64) -> rusqlite::Result<Option<StoredListing>> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM listings WHERE listing_id = ?1", COLS),
                params![listing_id as i64],
                row_to_stored,
            )
            .optional()
    }

    /// Вставка или обновление по ID объявления. Повторное сканирование того же
    /// объявления никогда не создаёт второй записи.
    pub fn upsert(&self, obs: &Observation, quality: &Quality) -> rusqlite::Result<Upsert> {
        let identity = identity_key(obs.category, &obs.title, &obs.attributes);
        let attrs_json =
            serde_json::to_string(&obs.attributes).unwrap_or_else(|_| "{}".to_string());
        let id = obs.listing_id as i64;
        let price = obs.price as i64;
        let seen = obs.seen_at;

        match self.get(obs.listing_id)? {
            None => {
                self.conn.execute(
                    "INSERT INTO listings
                        (listing_id, category, identity, title, attributes, price,
                         first_seen, last_seen, expires_at, quality, reasons)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        obs.category.as_str(),
                        identity,
                        obs.title,
                        attrs_json,
                        price,
                        seen,
                        obs.expires_at,
                        quality.db_tag(),
                        quality.reasons()
                    ],
                )?;
                self.conn.execute(
                    "INSERT INTO price_history (listing_id, price, seen_at) VALUES (?1, ?2, ?3)",
                    params![id, price, seen],
                )?;
                Ok(Upsert::Inserted)
            }
            Some(old) => {
                let new_price = if old.manual_price { old.price as i64 } else { price };
                let price_changed = new_price != old.price as i64;
                self.conn.execute(
                    "UPDATE listings SET
                        last_seen  = ?2,
                        expires_at = COALESCE(?3, expires_at),
                        price      = ?4,
                        title      = CASE WHEN manual_fields = 1 THEN title ELSE ?5 END,
                        attributes = CASE WHEN manual_fields = 1 THEN attributes ELSE ?6 END,
                        identity   = CASE WHEN manual_fields = 1 THEN identity ELSE ?7 END,
                        quality    = CASE WHEN quality = 'manual' THEN quality ELSE ?8 END,
                        reasons    = CASE WHEN quality = 'manual' THEN reasons ELSE ?9 END
                     WHERE listing_id = ?1",
                    params![
                        id,
                        seen,
                        obs.expires_at,
                        new_price,
                        obs.title,
                        attrs_json,
                        identity,
                        quality.db_tag(),
                        quality.reasons()
                    ],
                )?;
                if price_changed {
                    self.conn.execute(
                        "INSERT OR IGNORE INTO price_history (listing_id, price, seen_at)
                         VALUES (?1, ?2, ?3)",
                        params![id, new_price, seen],
                    )?;
                    Ok(Upsert::PriceChanged)
                } else {
                    Ok(Upsert::Updated)
                }
            }
        }
    }

    /// Ручное исправление названия. Ключ сопоставления пересчитывается.
    pub fn correct_title(&self, listing_id: u64, title: &str) -> rusqlite::Result<bool> {
        let Some(old) = self.get(listing_id)? else {
            return Ok(false);
        };
        let identity = identity_key(old.category, title, &old.attributes);
        self.conn.execute(
            "UPDATE listings SET title = ?2, identity = ?3, manual_fields = 1,
                quality = 'manual', reasons = '' WHERE listing_id = ?1",
            params![listing_id as i64, title, identity],
        )?;
        Ok(true)
    }

    /// Ручная установка характеристик (например, после просмотра карточки предмета).
    pub fn set_attributes(&self, listing_id: u64, attrs: &Attributes) -> rusqlite::Result<bool> {
        let Some(old) = self.get(listing_id)? else {
            return Ok(false);
        };
        let identity = identity_key(old.category, &old.title, attrs);
        let json = serde_json::to_string(attrs).unwrap_or_else(|_| "{}".to_string());
        self.conn.execute(
            "UPDATE listings SET attributes = ?2, identity = ?3, manual_fields = 1,
                quality = 'manual', reasons = '' WHERE listing_id = ?1",
            params![listing_id as i64, json, identity],
        )?;
        Ok(true)
    }

    /// Ручная правка цены. Последующие сканирования её не перезаписывают.
    pub fn correct_price(&self, listing_id: u64, price: u64, at: i64) -> rusqlite::Result<bool> {
        if self.get(listing_id)?.is_none() {
            return Ok(false);
        }
        let id = listing_id as i64;
        self.conn.execute(
            "UPDATE listings SET price = ?2, manual_price = 1, quality = 'manual', reasons = ''
             WHERE listing_id = ?1",
            params![id, price as i64],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO price_history (listing_id, price, seen_at) VALUES (?1, ?2, ?3)",
            params![id, price as i64, at],
        )?;
        Ok(true)
    }

    /// Исключить объявление из статистики (например, аномальная или ошибочная запись).
    pub fn set_excluded(&self, listing_id: u64, excluded: bool) -> rusqlite::Result<bool> {
        let n = self.conn.execute(
            "UPDATE listings SET excluded = ?2 WHERE listing_id = ?1",
            params![listing_id as i64, excluded as i64],
        )?;
        Ok(n > 0)
    }

    /// Цены для статистики: только проверенные, не исключённые и не истёкшие объявления,
    /// замеченные не раньше `since`.
    pub fn usable_prices(&self, identity: &str, since: i64, now: i64) -> rusqlite::Result<Vec<u64>> {
        let mut stmt = self.conn.prepare(
            "SELECT price FROM listings
             WHERE identity = ?1 AND quality IN ('trusted', 'manual') AND excluded = 0
               AND last_seen >= ?2 AND (expires_at IS NULL OR expires_at > ?3)",
        )?;
        let rows = stmt.query_map(params![identity, since, now], |r| {
            r.get::<_, i64>(0).map(|p| p as u64)
        })?;
        rows.collect()
    }

    pub fn usable_count(&self, identity: &str, since: i64, now: i64) -> rusqlite::Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM listings
             WHERE identity = ?1 AND quality IN ('trusted', 'manual') AND excluded = 0
               AND last_seen >= ?2 AND (expires_at IS NULL OR expires_at > ?3)",
            params![identity, since, now],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Очередь ручной проверки: строки, которые сохранены, но не попали в статистику.
    pub fn review_queue(&self) -> rusqlite::Result<Vec<ReviewItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT listing_id, title, price, reasons FROM listings
             WHERE quality = 'review' AND excluded = 0 ORDER BY last_seen DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ReviewItem {
                listing_id: r.get::<_, i64>(0)? as u64,
                title: r.get(1)?,
                price: r.get::<_, i64>(2)? as u64,
                reasons: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    /// Проверенные объявления категории (для рекомендаций транспорта).
    pub fn usable_by_category(&self, category: &str, since: i64, now: i64) -> rusqlite::Result<Vec<StoredListing>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM listings WHERE category = ?1 AND quality IN ('trusted', 'manual')
               AND excluded = 0 AND last_seen >= ?2 AND (expires_at IS NULL OR expires_at > ?3)
             ORDER BY last_seen DESC",
            COLS
        ))?;
        let rows = stmt.query_map(params![category, since, now], row_to_stored)?;
        rows.collect()
    }

    /// Все объявления, новые первыми (для вкладки «Маркетплейс»).
    pub fn all_listings(&self, limit: i64) -> rusqlite::Result<Vec<StoredListing>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM listings WHERE excluded = 0 ORDER BY last_seen DESC, listing_id DESC LIMIT ?1",
            COLS
        ))?;
        let rows = stmt.query_map(params![limit], row_to_stored)?;
        rows.collect()
    }

    pub fn add_favorite(&self, listing_id: u64, at: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO favorites (listing_id, added_at) VALUES (?1, ?2)",
            params![listing_id as i64, at],
        )?;
        Ok(())
    }

    pub fn remove_favorite(&self, listing_id: u64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM favorites WHERE listing_id = ?1", params![listing_id as i64])?;
        Ok(())
    }

    pub fn is_favorite(&self, listing_id: u64) -> rusqlite::Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM favorites WHERE listing_id = ?1",
            params![listing_id as i64],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// Избранные объявления (с последними данными из listings).
    pub fn favorites(&self) -> rusqlite::Result<Vec<StoredListing>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM listings WHERE listing_id IN (SELECT listing_id FROM favorites)
             ORDER BY last_seen DESC",
            COLS
        ))?;
        let rows = stmt.query_map([], row_to_stored)?;
        rows.collect()
    }

    pub fn price_history(&self, listing_id: u64) -> rusqlite::Result<Vec<(i64, u64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT seen_at, price FROM price_history WHERE listing_id = ?1 ORDER BY seen_at",
        )?;
        let rows = stmt.query_map(params![listing_id as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn attrs() -> Attributes {
        [
            ("тип одежды".to_string(), "Верх".to_string()),
            ("происхождение".to_string(), "Кейс Летний пропуск 2024".to_string()),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>()
    }

    fn obs(id: u64, price: u64, at: i64) -> Observation {
        Observation {
            listing_id: id,
            category: Category::Clothing,
            title: "Коричневая пижамная футболка".into(),
            attributes: attrs(),
            price,
            expires_at: None,
            seen_at: at,
        }
    }

    fn identity() -> String {
        identity_key(Category::Clothing, "Коричневая пижамная футболка", &attrs())
    }

    #[test]
    fn rescanning_same_listing_does_not_duplicate() {
        let s = Store::in_memory().unwrap();
        assert_eq!(s.upsert(&obs(1886498, 11_500_000, 100), &Quality::Trusted).unwrap(), Upsert::Inserted);
        assert_eq!(s.upsert(&obs(1886498, 11_500_000, 200), &Quality::Trusted).unwrap(), Upsert::Updated);
        assert_eq!(s.upsert(&obs(1886498, 11_500_000, 300), &Quality::Trusted).unwrap(), Upsert::Updated);
        assert_eq!(s.count().unwrap(), 1);
        assert_eq!(s.get(1886498).unwrap().unwrap().first_seen, 100);
        assert_eq!(s.get(1886498).unwrap().unwrap().last_seen, 300);
    }

    #[test]
    fn price_change_is_recorded_in_history() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 1_000, 100), &Quality::Trusted).unwrap();
        assert_eq!(s.upsert(&obs(1, 900, 200), &Quality::Trusted).unwrap(), Upsert::PriceChanged);
        assert_eq!(s.price_history(1).unwrap(), vec![(100, 1_000), (200, 900)]);
    }

    #[test]
    fn review_rows_are_excluded_from_statistics() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 1_000, 100), &Quality::Trusted).unwrap();
        s.upsert(&obs(2, 9_999_999, 100), &Quality::Review(vec!["x".into()])).unwrap();
        assert_eq!(s.usable_prices(&identity(), 0, 100).unwrap(), vec![1_000]);
        assert_eq!(s.review_queue().unwrap().len(), 1);
    }

    #[test]
    fn expired_and_stale_listings_are_excluded() {
        let s = Store::in_memory().unwrap();
        let mut expired = obs(1, 1_000, 100);
        expired.expires_at = Some(500);
        s.upsert(&expired, &Quality::Trusted).unwrap();
        s.upsert(&obs(2, 2_000, 100), &Quality::Trusted).unwrap();
        // now = 1000: объявление 1 истекло, объявление 2 без срока действует
        assert_eq!(s.usable_prices(&identity(), 0, 1_000).unwrap(), vec![2_000]);
        // окно since = 150: объявление 2 давно не замечалось, поэтому устарело
        assert!(s.usable_prices(&identity(), 150, 150).unwrap().is_empty());
    }

    #[test]
    fn manual_price_survives_rescan() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 11_500_000, 100), &Quality::Trusted).unwrap();
        assert!(s.correct_price(1, 9_000_000, 150).unwrap());
        assert_eq!(s.upsert(&obs(1, 11_500_000, 200), &Quality::Trusted).unwrap(), Upsert::Updated);
        let got = s.get(1).unwrap().unwrap();
        assert_eq!(got.price, 9_000_000);
        assert_eq!(got.quality, "manual");
    }

    #[test]
    fn manual_title_correction_recomputes_identity() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 1_000, 100), &Quality::Review(vec!["ocr".into()])).unwrap();
        assert!(s.correct_title(1, "Зеленая пижамная футболка").unwrap());
        let got = s.get(1).unwrap().unwrap();
        assert_eq!(got.quality, "manual");
        assert_ne!(got.identity, identity());
        // перезапись сканом не должна откатить исправление
        s.upsert(&obs(1, 1_000, 200), &Quality::Review(vec!["ocr".into()])).unwrap();
        assert_eq!(s.get(1).unwrap().unwrap().title, "Зеленая пижамная футболка");
    }

    #[test]
    fn set_attributes_makes_listing_usable() {
        let s = Store::in_memory().unwrap();
        let mut o = obs(1, 1_000, 100);
        o.attributes = Attributes::new();
        s.upsert(&o, &Quality::Review(vec!["нет характеристик".into()])).unwrap();
        assert!(s.set_attributes(1, &attrs()).unwrap());
        let got = s.get(1).unwrap().unwrap();
        assert_eq!(got.identity, identity());
        assert_eq!(s.usable_prices(&identity(), 0, 100).unwrap(), vec![1_000]);
    }

    #[test]
    fn excluded_listing_is_not_used() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 1_000, 100), &Quality::Trusted).unwrap();
        s.set_excluded(1, true).unwrap();
        assert!(s.usable_prices(&identity(), 0, 100).unwrap().is_empty());
    }

    #[test]
    fn favorites_add_list_remove() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(7, 1_000, 100), &Quality::Trusted).unwrap();
        s.add_favorite(7, 200).unwrap();
        assert!(s.is_favorite(7).unwrap());
        assert_eq!(s.favorites().unwrap().len(), 1);
        s.remove_favorite(7).unwrap();
        assert!(!s.is_favorite(7).unwrap());
        assert!(s.favorites().unwrap().is_empty());
    }

    #[test]
    fn all_listings_newest_first() {
        let s = Store::in_memory().unwrap();
        s.upsert(&obs(1, 1_000, 100), &Quality::Trusted).unwrap();
        s.upsert(&obs(2, 2_000, 300), &Quality::Trusted).unwrap();
        let all = s.all_listings(10).unwrap();
        assert_eq!(all[0].listing_id, 2);
    }

    #[test]
    fn data_persists_between_runs() {
        let path = std::env::temp_dir().join(format!("mf_persist_{}.db", std::process::id()));
        let path_str = path.to_string_lossy().to_string();
        {
            let s = Store::open(&path_str).unwrap();
            s.upsert(&obs(42, 1_234_000, 100), &Quality::Trusted).unwrap();
        }
        {
            let s = Store::open(&path_str).unwrap();
            let got = s.get(42).unwrap().expect("запись должна сохраниться");
            assert_eq!(got.price, 1_234_000);
            assert_eq!(s.upsert(&obs(42, 1_234_000, 200), &Quality::Trusted).unwrap(), Upsert::Updated);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn migrates_v1_database_to_v2_without_losing_rows() {
        let path = std::env::temp_dir().join(format!("mf_migrate_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            // имитация базы, созданной версией 0.2 (только схема v1)
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO listings (listing_id, category, identity, title, attributes, price,
                    first_seen, last_seen, quality) VALUES (1, 'clothing', 'k', 't', '{}', 1000, 1, 1, 'trusted')",
                [],
            )
            .unwrap();
        }
        {
            let s = Store::open(&path.to_string_lossy()).unwrap();
            assert_eq!(s.get(1).unwrap().unwrap().price, 1000);
            s.add_favorite(1, 5).unwrap();
            assert!(s.is_favorite(1).unwrap());
        }
        let conn = Connection::open(&path).unwrap();
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        drop(conn);
        let _ = std::fs::remove_file(&path);
    }
}
