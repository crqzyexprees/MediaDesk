use crate::recipe::{web_url, Item, Recipe};
use crate::search::SearchScope;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt, path::Path};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Serialize)]
pub struct Entry {
    pub key: i64,
    pub site: String,
    pub site_id: String,
    pub title: String,
    pub url: String,
    pub favorite: bool,
    pub position: Option<f64>,
    pub completed: bool,
    pub duration: Option<f64>,
}
#[derive(Serialize)]
pub struct Collection {
    pub id: i64,
    pub name: String,
}

#[derive(Serialize)]
pub struct SavedWebsite {
    pub id: i64,
    pub label: String,
    pub url: String,
    pub search_url: Option<String>,
    pub collections: Vec<String>,
    /// Switched on in the context it was listed for (a Collection, or a search).
    pub enabled: bool,
    /// Switched on for every Search scope.
    pub global_enabled: bool,
}

pub struct Library(Connection);

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        let mut db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 1 {
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos();
            let backup = path.with_file_name(format!("library-before-v2-{timestamp}.db"));
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&backup)?;
            if let Err(error) = db.execute("VACUUM INTO ?1", [backup.to_string_lossy().as_ref()]) {
                let _ = std::fs::remove_file(&backup);
                return Err(error.into());
            }
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => tx.execute_batch("
                CREATE TABLE media (
                    id INTEGER PRIMARY KEY, site_id TEXT NOT NULL, site TEXT NOT NULL,
                    external_id TEXT NOT NULL, url TEXT NOT NULL, title TEXT NOT NULL,
                    thumb TEXT, duration REAL, tags TEXT NOT NULL, parent TEXT,
                    first_seen INTEGER NOT NULL DEFAULT (unixepoch()),
                    last_seen INTEGER NOT NULL DEFAULT (unixepoch()),
                    UNIQUE(site_id, external_id)
                );
                CREATE TABLE history (
                    media_id INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
                    opened_at INTEGER NOT NULL DEFAULT (unixepoch()),
                    position_s REAL,
                    completed INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE favorites (media_id INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE);
                CREATE TABLE collections (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
                CREATE TABLE collection_items (
                    collection_id INTEGER REFERENCES collections(id) ON DELETE CASCADE,
                    media_id INTEGER REFERENCES media(id) ON DELETE CASCADE,
                    PRIMARY KEY(collection_id, media_id)
                );
                CREATE VIRTUAL TABLE media_fts USING fts5(title, tags, content='media', content_rowid='id');
                CREATE TRIGGER media_ai AFTER INSERT ON media BEGIN
                    INSERT INTO media_fts(rowid,title,tags) VALUES(new.id,new.title,new.tags);
                END;
                CREATE TRIGGER media_au AFTER UPDATE OF title,tags ON media BEGIN
                    INSERT INTO media_fts(media_fts,rowid,title,tags) VALUES('delete',old.id,old.title,old.tags);
                    INSERT INTO media_fts(rowid,title,tags) VALUES(new.id,new.title,new.tags);
                END;
                CREATE TRIGGER media_ad AFTER DELETE ON media BEGIN
                    INSERT INTO media_fts(media_fts,rowid,title,tags) VALUES('delete',old.id,old.title,old.tags);
                END;
                PRAGMA user_version=2;
            ")?,
            1 => tx.execute_batch("
                ALTER TABLE history ADD COLUMN position_s REAL;
                ALTER TABLE history ADD COLUMN completed INTEGER NOT NULL DEFAULT 0;
                PRAGMA user_version=2;
            ")?,
            2 => {}
            _ => return Err(format!("Library format {version} is newer than this app").into()),
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS source_preferences (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL CHECK(enabled IN (0,1)));")?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS domain_recovery (id TEXT PRIMARY KEY, state TEXT NOT NULL);")?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS saved_websites (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                label TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS collection_websites (
                collection_id INTEGER REFERENCES collections(id) ON DELETE CASCADE,
                website_id INTEGER REFERENCES saved_websites(id) ON DELETE CASCADE,
                enabled INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY(collection_id, website_id)
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_media_last_seen ON media(last_seen DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_history_opened_at ON history(opened_at DESC, media_id DESC);
            CREATE INDEX IF NOT EXISTS idx_collection_items_media ON collection_items(media_id);
            CREATE INDEX IF NOT EXISTS idx_collection_websites_site ON collection_websites(website_id);",
        )?;
        let has_enabled: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('collection_websites') WHERE name='enabled')",
            [],
            |row| row.get(0),
        )?;
        if !has_enabled {
            tx.execute_batch(
                "ALTER TABLE collection_websites ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;",
            )?;
        }
        let has_search_url: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('saved_websites') WHERE name='search_url')",
            [],
            |row| row.get(0),
        )?;
        if !has_search_url {
            tx.execute_batch("ALTER TABLE saved_websites ADD COLUMN search_url TEXT;")?;
        }
        let has_global_enabled: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('saved_websites') WHERE name='enabled')",
            [],
            |row| row.get(0),
        )?;
        if !has_global_enabled {
            tx.execute_batch(
                "ALTER TABLE saved_websites ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;",
            )?;
        }
        tx.commit()?;
        Ok(Self(db))
    }

    pub fn save(&mut self, recipe: &Recipe, items: &[Item]) -> Result<Vec<Entry>> {
        self.save_with_source(&recipe.id, &recipe.label, items)
    }

    pub fn save_universal(
        &mut self,
        site_id: &str,
        site_label: &str,
        items: &[Item],
    ) -> Result<Vec<Entry>> {
        self.save_with_source(site_id, site_label, items)
    }

    fn save_with_source(
        &mut self,
        site_id: &str,
        site_label: &str,
        items: &[Item],
    ) -> Result<Vec<Entry>> {
        let tx = self.0.transaction()?;
        let mut entries = Vec::new();
        {
            let mut upsert = tx.prepare_cached(
                "
                INSERT INTO media(site_id,site,external_id,url,title,thumb,duration,tags,parent)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                ON CONFLICT(site_id,external_id) DO UPDATE SET site=excluded.site,url=excluded.url,
                    title=excluded.title,thumb=excluded.thumb,duration=excluded.duration,
                    tags=excluded.tags,parent=excluded.parent,last_seen=unixepoch()
                RETURNING id
            ",
            )?;
            let mut fav_check =
                tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM favorites WHERE media_id=?1)")?;
            for item in items {
                let key: i64 = upsert.query_row(
                    params![
                        site_id,
                        site_label,
                        item.id,
                        item.url,
                        item.title,
                        item.thumb,
                        item.duration,
                        item.tags.join(" "),
                        item.parent
                    ],
                    |row| row.get(0),
                )?;
                let favorite: bool = fav_check.query_row([key], |row| row.get(0))?;
                entries.push(Entry {
                    key,
                    site: site_label.to_owned(),
                    site_id: site_id.to_owned(),
                    title: item.title.clone(),
                    url: item.url.clone(),
                    favorite,
                    position: None,
                    completed: false,
                    duration: item.duration,
                });
            }
        }
        tx.commit()?;
        Ok(entries)
    }

    pub fn open_item(&self, key: i64) -> Result<Entry> {
        self.0.query_row(
            "SELECT id,site,title,url,EXISTS(SELECT 1 FROM favorites WHERE media_id=media.id),NULL,0,site_id,duration FROM media WHERE id=?1",
            [key], Self::entry).map_err(Into::into)
    }

    pub fn record_open(&self, key: i64) -> Result<()> {
        self.0.execute("INSERT INTO history(media_id) VALUES(?1) ON CONFLICT(media_id) DO UPDATE SET opened_at=unixepoch()", [key])?;
        Ok(())
    }

    pub fn record_playback(&self, key: i64, position: f64, ended: bool) -> Result<()> {
        let valid_pos = position.is_finite() && position > 0.0;
        if !valid_pos && !ended {
            return Ok(());
        }
        if valid_pos {
            self.0.execute(
                "UPDATE history SET position_s=?2,completed=max(completed,?3) WHERE media_id=?1",
                params![key, position, ended],
            )?;
        } else {
            self.0.execute(
                "UPDATE history SET completed=1 WHERE media_id=?1",
                params![key],
            )?;
        }
        Ok(())
    }

    pub fn remove_history(&self, key: i64) -> Result<()> {
        self.0
            .execute("DELETE FROM history WHERE media_id=?1", [key])?;
        Ok(())
    }

    pub fn clear_history(&self) -> Result<()> {
        self.0.execute("DELETE FROM history", [])?;
        Ok(())
    }

    pub fn favorite(&self, key: i64, selected: bool) -> Result<()> {
        if selected {
            self.0.execute(
                "INSERT OR IGNORE INTO favorites(media_id) VALUES(?1)",
                [key],
            )?;
        } else {
            self.0
                .execute("DELETE FROM favorites WHERE media_id=?1", [key])?;
        }
        Ok(())
    }

    pub fn domain_recovery(&self, id: &str) -> Result<crate::domains::Recovery> {
        use rusqlite::OptionalExtension;
        let state: Option<String> = self
            .0
            .query_row(
                "SELECT state FROM domain_recovery WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        match state {
            Some(state) => Ok(serde_json::from_str(&state)?),
            None => Ok(crate::domains::Recovery::default()),
        }
    }

    pub fn save_domain_recovery(&self, id: &str, state: &crate::domains::Recovery) -> Result<()> {
        self.0.execute(
            "INSERT INTO domain_recovery(id,state) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET state=excluded.state",
            params![id, serde_json::to_string(state)?],
        )?;
        Ok(())
    }

    pub fn reset_domain_recovery(&self, id: &str) -> Result<bool> {
        Ok(self
            .0
            .execute("DELETE FROM domain_recovery WHERE id=?1", [id])?
            != 0)
    }

    pub fn source_enabled(&self, id: &str) -> Result<bool> {
        let enabled = self.0.query_row(
            "SELECT coalesce((SELECT enabled FROM source_preferences WHERE id=?1),1)",
            [id],
            |row| row.get(0),
        )?;
        Ok(enabled)
    }

    pub fn set_source_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.0.execute(
            "INSERT INTO source_preferences(id,enabled) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled",
            params![id, enabled],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .0
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn save_website(&self, address: &str, label: &str) -> Result<bool> {
        Ok(self.save_website_in_collection(address, label, None)?.0)
    }

    pub fn save_website_in_collection(
        &self,
        address: &str,
        label: &str,
        collection_id: Option<i64>,
    ) -> Result<(bool, bool)> {
        let address = address.trim();
        let label = label.trim();
        if address.is_empty() || address.len() > 2048 || address.chars().any(char::is_whitespace) {
            return Err("Enter a website address up to 2,048 bytes without spaces".into());
        }
        if label.chars().count() > 80 || label.chars().any(char::is_control) {
            return Err("Enter a website name up to 80 characters".into());
        }
        let has_scheme = address.split_once("://").is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
        });
        let url = if has_scheme {
            web_url(address)?
        } else {
            let host = address.split(['/', '?', '#']).next().unwrap_or_default();
            if !host.starts_with('[')
                && host
                    .split_once(':')
                    .is_some_and(|(_, port)| port.parse::<u16>().is_err())
            {
                return Err("Enter a website address beginning with http:// or https://".into());
            }
            web_url(&format!("https://{address}"))?
        };
        let label = if label.is_empty() {
            url.host_str().unwrap_or_default()
        } else {
            label
        };
        let added = self.0.execute(
            "INSERT INTO saved_websites(url,label) VALUES(?1,?2) ON CONFLICT(url) DO NOTHING",
            params![url.as_str(), label],
        )?;
        let linked = if let Some(cid) = collection_id {
            let site_id: i64 = self.0.query_row(
                "SELECT id FROM saved_websites WHERE url=?1",
                [url.as_str()],
                |row| row.get(0),
            )?;
            self.0.execute(
                "INSERT OR IGNORE INTO collection_websites(collection_id,website_id) VALUES(?1,?2)",
                [cid, site_id],
            )? != 0
        } else {
            false
        };
        Ok((added != 0, linked))
    }

    fn website_collections(&self, website_id: i64) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT c.name FROM collections c
             JOIN collection_websites cw ON cw.collection_id = c.id
             WHERE cw.website_id = ?1 ORDER BY c.name",
        )?;
        let names = stmt.query_map([website_id], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    pub fn saved_websites(&self) -> Result<Vec<SavedWebsite>> {
        let mut statement = self.0.prepare(
            "SELECT id,label,url,search_url,enabled FROM saved_websites ORDER BY label COLLATE NOCASE, id",
        )?;
        let rows: Vec<(i64, String, String, Option<String>, bool)> = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut websites = Vec::with_capacity(rows.len());
        for (id, label, url, search_url, enabled) in rows {
            let collections = self.website_collections(id).unwrap_or_default();
            websites.push(SavedWebsite {
                id,
                label,
                url,
                search_url,
                collections,
                enabled,
                global_enabled: enabled,
            });
        }
        Ok(websites)
    }

    pub fn saved_website(&self, id: i64) -> Result<SavedWebsite> {
        let (id, label, url, search_url, enabled): (i64, String, String, Option<String>, bool) =
            self.0.query_row(
                "SELECT id,label,url,search_url,enabled FROM saved_websites WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )?;
        let collections = self.website_collections(id).unwrap_or_default();
        Ok(SavedWebsite {
            id,
            label,
            url,
            search_url,
            collections,
            enabled,
            global_enabled: enabled,
        })
    }

    /// Switches a Saved website on or off for every Search scope.
    pub fn set_website_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        self.0.execute(
            "UPDATE saved_websites SET enabled=?2 WHERE id=?1",
            params![id, enabled],
        )?;
        Ok(())
    }

    /// The Saved websites a search in `scope` covers, in search order:
    /// collection websites first (collections by name, then the order they
    /// were added), then websites outside any collection.
    pub fn scope_websites(&self, scope: SearchScope) -> Result<Vec<SavedWebsite>> {
        let in_collections = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<Vec<i64>> {
            let mut statement = self.0.prepare(sql)?;
            let ids = statement.query_map(params, |row| row.get(0))?;
            Ok(ids.collect::<rusqlite::Result<_>>()?)
        };
        const BASE: &str = "SELECT cw.website_id FROM collection_websites cw
             JOIN collections c ON c.id=cw.collection_id
             JOIN saved_websites w ON w.id=cw.website_id
             WHERE w.enabled=1";
        let mut ids = match scope {
            SearchScope::Collection(collection) => in_collections(
                &format!("{BASE} AND cw.enabled=1 AND cw.collection_id=?1 ORDER BY cw.rowid"),
                &[&collection],
            )?,
            SearchScope::AllCollections => in_collections(
                &format!("{BASE} AND cw.enabled=1 ORDER BY c.name, cw.rowid"),
                &[],
            )?,
            SearchScope::AllSources => {
                let mut ids = in_collections(&format!("{BASE} ORDER BY c.name, cw.rowid"), &[])?;
                ids.extend(in_collections(
                    "SELECT id FROM saved_websites
                     WHERE enabled=1 AND id NOT IN (SELECT website_id FROM collection_websites)
                     ORDER BY id",
                    &[],
                )?);
                ids
            }
        };
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(*id));
        ids.into_iter().map(|id| self.saved_website(id)).collect()
    }

    /// The Recipe IDs whose media items appear in `scope`, or `None` when the
    /// scope does not limit Recipes.
    pub fn scope_site_ids(&self, scope: SearchScope) -> Result<Option<Vec<String>>> {
        match scope {
            SearchScope::AllSources => Ok(None),
            SearchScope::Collection(collection) => Ok(Some(self.collection_site_ids(collection)?)),
            SearchScope::AllCollections => {
                let mut statement = self.0.prepare(
                    "SELECT DISTINCT m.site_id FROM media m
                     JOIN collection_items ci ON m.id=ci.media_id
                     ORDER BY m.site_id",
                )?;
                let ids = statement.query_map([], |row| row.get(0))?;
                Ok(Some(ids.collect::<rusqlite::Result<_>>()?))
            }
        }
    }

    pub fn set_website_search_url(&self, id: i64, search_url: Option<&str>) -> Result<()> {
        let normalized = match search_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                if !raw.contains("{q}") {
                    return Err("Search URL template must contain {q}".into());
                }
                let candidate = if raw.contains("://") {
                    raw.to_owned()
                } else {
                    format!("https://{raw}")
                };
                web_url(&candidate.replace("{q}", "sample"))?;
                Some(candidate)
            }
            None => None,
        };
        self.0.execute(
            "UPDATE saved_websites SET search_url=?2 WHERE id=?1",
            params![id, normalized],
        )?;
        Ok(())
    }

    pub fn bulk_save_websites(
        &mut self,
        entries: &[(String, String)],
        collection_id: Option<i64>,
    ) -> Result<(usize, usize)> {
        let tx = self.0.transaction()?;
        let mut saved = 0usize;
        let mut skipped = 0usize;
        for (raw_url, raw_label) in entries.iter().take(500) {
            let address = raw_url.trim();
            let label = raw_label.trim();
            if address.is_empty()
                || address.len() > 2048
                || address.chars().any(char::is_whitespace)
                || label.chars().any(char::is_control)
            {
                skipped += 1;
                continue;
            }
            let has_scheme = address.split_once("://").is_some_and(|(scheme, _)| {
                !scheme.is_empty()
                    && scheme.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')
                    })
            });
            let Ok(url) = (if has_scheme {
                web_url(address)
            } else {
                web_url(&format!("https://{address}"))
            }) else {
                skipped += 1;
                continue;
            };
            let clean_label: String = if label.is_empty() {
                url.host_str().unwrap_or_default().to_owned()
            } else {
                label.chars().take(80).collect()
            };
            let added = tx.execute(
                "INSERT INTO saved_websites(url,label) VALUES(?1,?2) ON CONFLICT(url) DO NOTHING",
                params![url.as_str(), clean_label],
            )?;
            let linked = if let Some(cid) = collection_id {
                let site_id: i64 = tx.query_row(
                    "SELECT id FROM saved_websites WHERE url=?1",
                    [url.as_str()],
                    |row| row.get(0),
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO collection_websites(collection_id,website_id,enabled) VALUES(?1,?2,1)",
                    [cid, site_id],
                )?
            } else {
                0
            };
            if added > 0 || linked > 0 {
                saved += 1;
            } else {
                skipped += 1;
            }
        }
        tx.commit()?;
        Ok((saved, skipped))
    }

    pub fn collection_website(&self, collection: i64, website: i64, add: bool) -> Result<()> {
        let sql = if add {
            "INSERT OR IGNORE INTO collection_websites(collection_id,website_id,enabled) VALUES(?1,?2,1)"
        } else {
            "DELETE FROM collection_websites WHERE collection_id=?1 AND website_id=?2"
        };
        self.0.execute(sql, [collection, website])?;
        Ok(())
    }

    pub fn set_collection_website_enabled(
        &self,
        collection: i64,
        website: i64,
        enabled: bool,
    ) -> Result<()> {
        self.0.execute(
            "UPDATE collection_websites SET enabled=?3 WHERE collection_id=?1 AND website_id=?2",
            params![collection, website, enabled],
        )?;
        Ok(())
    }

    pub fn set_all_collection_websites_enabled(
        &self,
        collection: i64,
        enabled: bool,
    ) -> Result<()> {
        self.0.execute(
            "UPDATE collection_websites SET enabled=?2 WHERE collection_id=?1",
            params![collection, enabled],
        )?;
        Ok(())
    }

    pub fn collection_websites(&self, collection: i64) -> Result<Vec<SavedWebsite>> {
        let mut statement = self.0.prepare(
            "SELECT w.id,w.label,w.url,w.search_url,cw.enabled,w.enabled FROM saved_websites w
             JOIN collection_websites cw ON w.id=cw.website_id
             WHERE cw.collection_id=?1 ORDER BY cw.enabled DESC, w.label COLLATE NOCASE, w.id",
        )?;
        type Row = (i64, String, String, Option<String>, bool, bool);
        let rows: Vec<Row> = statement
            .query_map([collection], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut websites = Vec::with_capacity(rows.len());
        for (id, label, url, search_url, enabled, global_enabled) in rows {
            let collections = self.website_collections(id).unwrap_or_default();
            websites.push(SavedWebsite {
                id,
                label,
                url,
                search_url,
                collections,
                enabled,
                global_enabled,
            });
        }
        Ok(websites)
    }

    pub fn collection_site_ids(&self, collection: i64) -> Result<Vec<String>> {
        let mut statement = self.0.prepare(
            "SELECT DISTINCT m.site_id FROM media m
             JOIN collection_items ci ON m.id=ci.media_id
             WHERE ci.collection_id=?1",
        )?;
        let ids = statement.query_map([collection], |row| row.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    pub fn remove_website(&self, id: i64) -> Result<()> {
        self.0
            .execute("DELETE FROM saved_websites WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn collections(&self) -> Result<Vec<Collection>> {
        let mut statement = self
            .0
            .prepare("SELECT id,name FROM collections ORDER BY name")?;
        let items = statement.query_map([], |row| {
            Ok(Collection {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn create_collection(&self, name: &str) -> Result<bool> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err("Collection names must contain 1–80 characters".into());
        }
        let added = self
            .0
            .execute("INSERT OR IGNORE INTO collections(name) VALUES(?1)", [name])?;
        Ok(added != 0)
    }

    pub fn rename_collection(&self, id: i64, name: &str) -> Result<bool> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err("Collection names must contain 1–80 characters".into());
        }
        let updated = self.0.execute(
            "UPDATE OR IGNORE collections SET name=?2 WHERE id=?1",
            params![id, name],
        )?;
        Ok(updated != 0)
    }

    pub fn delete_collection(&self, id: i64) -> Result<()> {
        self.0
            .execute("DELETE FROM collections WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn collection_item(&self, collection: i64, item: i64, add: bool) -> Result<()> {
        let sql = if add {
            "INSERT OR IGNORE INTO collection_items(collection_id,media_id) VALUES(?1,?2)"
        } else {
            "DELETE FROM collection_items WHERE collection_id=?1 AND media_id=?2"
        };
        self.0.execute(sql, [collection, item])?;
        Ok(())
    }

    pub fn collection_entries(&self, collection: i64) -> Result<Vec<Entry>> {
        let mut statement = self.0.prepare(
            "
            SELECT m.id,m.site,m.title,m.url,EXISTS(SELECT 1 FROM favorites WHERE media_id=m.id),NULL,0,m.site_id,m.duration
            FROM media m JOIN collection_items ci ON m.id=ci.media_id
            WHERE ci.collection_id=?1 ORDER BY m.title,m.id
        ",
        )?;
        let items = statement.query_map([collection], Self::entry)?;
        Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn entries(
        &self,
        view: &str,
        query: &str,
        offset: usize,
        collection_id: Option<i64>,
    ) -> Result<(Vec<Entry>, bool)> {
        const PAGE_SIZE: usize = 200;
        let has_query = view == "saved" && !query.trim().is_empty();
        let has_collection = view == "saved" && collection_id.is_some();
        let condition = match view {
            "saved" if has_query && has_collection => {
                "JOIN media_fts ON media_fts.rowid=m.id JOIN collection_items ci ON ci.media_id=m.id AND ci.collection_id=?2 WHERE media_fts MATCH ?1 ORDER BY rank,m.last_seen DESC,m.id DESC"
            }
            "saved" if has_query => {
                "JOIN media_fts ON media_fts.rowid=m.id WHERE media_fts MATCH ?1 ORDER BY rank,m.last_seen DESC,m.id DESC"
            }
            "saved" if has_collection => {
                "JOIN collection_items ci ON ci.media_id=m.id AND ci.collection_id=?1 ORDER BY m.last_seen DESC,m.id DESC"
            }
            "saved" => "ORDER BY m.last_seen DESC,m.id DESC",
            "history" => "JOIN history h ON h.media_id=m.id ORDER BY h.opened_at DESC,m.id DESC",
            "favorites" => {
                "WHERE EXISTS(SELECT 1 FROM favorites WHERE media_id=m.id) ORDER BY m.last_seen DESC,m.id DESC"
            }
            _ => return Err("Unknown library view".into()),
        };
        let progress = if view == "history" {
            "h.position_s,h.completed"
        } else {
            "NULL,0"
        };
        let offset_param = match (has_query, has_collection) {
            (true, true) => "?3",
            (true, false) | (false, true) => "?2",
            (false, false) => "?1",
        };
        let limit = (PAGE_SIZE + 1) as i64;
        let offset_val = i64::try_from(offset).unwrap_or(i64::MAX);
        let mut stmt = self.0.prepare(&format!(
            "SELECT m.id,m.site,m.title,m.url,EXISTS(SELECT 1 FROM favorites WHERE media_id=m.id),{progress},m.site_id,m.duration
             FROM media m {condition} LIMIT {limit} OFFSET {offset_param}"
        ))?;
        let mut out = Vec::new();
        if has_query {
            let terms: Vec<_> = query
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .take(20)
                .map(|s| format!("\"{s}\"*"))
                .collect();
            if !terms.is_empty() {
                let fts = terms.join(" AND ");
                if let Some(cid) = collection_id {
                    for row in stmt.query_map(params![fts, cid, offset_val], Self::entry)? {
                        out.push(row?);
                    }
                } else {
                    for row in stmt.query_map(params![fts, offset_val], Self::entry)? {
                        out.push(row?);
                    }
                }
            }
        } else if let Some(cid) = collection_id.filter(|_| view == "saved") {
            for row in stmt.query_map(params![cid, offset_val], Self::entry)? {
                out.push(row?);
            }
        } else {
            for row in stmt.query_map([offset_val], Self::entry)? {
                out.push(row?);
            }
        }
        let has_more = out.len() > PAGE_SIZE;
        if has_more {
            out.truncate(PAGE_SIZE);
        }
        Ok((out, has_more))
    }

    fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
        Ok(Entry {
            key: row.get(0)?,
            site: row.get(1)?,
            title: row.get(2)?,
            url: row.get(3)?,
            favorite: row.get(4)?,
            position: row.get(5)?,
            completed: row.get(6)?,
            site_id: row.get(7)?,
            duration: row.get(8)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::SearchScope;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_library_path(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "mediadesk-{name}-{}-{unique}.db",
            std::process::id()
        ))
    }

    fn remove_library(path: &Path) {
        for suffix in ["", "-wal", "-shm"] {
            let file = PathBuf::from(format!("{}{suffix}", path.display()));
            if file.is_file() {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    fn with_library(name: &str, test: impl FnOnce(&mut Library) -> Result<()>) {
        let path = temp_library_path(name);
        let result = Library::open(&path).and_then(|mut library| test(&mut library));
        remove_library(&path);
        result.unwrap();
    }

    fn website_id(library: &Library, address: &str) -> i64 {
        library
            .saved_websites()
            .unwrap()
            .into_iter()
            .find(|site| site.url == address)
            .unwrap()
            .id
    }

    fn collection_id(library: &Library, name: &str) -> i64 {
        library
            .collections()
            .unwrap()
            .into_iter()
            .find(|collection| collection.name == name)
            .unwrap()
            .id
    }

    fn scope_urls(library: &Library, scope: SearchScope) -> Vec<String> {
        library
            .scope_websites(scope)
            .unwrap()
            .into_iter()
            .map(|site| site.url)
            .collect()
    }

    /// Movies: a (on), b (off).  Kids: c (on), b (on).  Loose: d (in no collection).
    fn scoped_fixture(library: &Library) -> Result<(i64, i64)> {
        library.create_collection("Movies")?;
        library.create_collection("Kids")?;
        let movies = collection_id(library, "Movies");
        let kids = collection_id(library, "Kids");
        library.save_website_in_collection("https://a.example/", "A", Some(movies))?;
        library.save_website_in_collection("https://b.example/", "B", Some(movies))?;
        library.save_website_in_collection("https://c.example/", "C", Some(kids))?;
        library.save_website_in_collection("https://b.example/", "B", Some(kids))?;
        library.save_website("https://d.example/", "D")?;
        let b = website_id(library, "https://b.example/");
        library.set_collection_website_enabled(movies, b, false)?;
        Ok((movies, kids))
    }

    #[test]
    fn single_collection_scope_lists_only_websites_switched_on_there_in_added_order() {
        with_library("scope-collection", |library| {
            let (movies, kids) = scoped_fixture(library)?;
            assert_eq!(
                scope_urls(library, SearchScope::Collection(movies)),
                ["https://a.example/"]
            );
            assert_eq!(
                scope_urls(library, SearchScope::Collection(kids)),
                ["https://c.example/", "https://b.example/"]
            );
            Ok(())
        });
    }

    #[test]
    fn all_collections_scope_includes_a_website_on_in_any_collection_once() {
        with_library("scope-all-collections", |library| {
            scoped_fixture(library)?;
            // Collections in display order (Kids, Movies), then added order.
            assert_eq!(
                scope_urls(library, SearchScope::AllCollections),
                [
                    "https://c.example/",
                    "https://b.example/",
                    "https://a.example/"
                ]
            );
            Ok(())
        });
    }

    #[test]
    fn all_collections_scope_skips_websites_switched_off_in_every_collection() {
        with_library("scope-all-collections-off", |library| {
            let (movies, kids) = scoped_fixture(library)?;
            let b = website_id(library, "https://b.example/");
            library.set_collection_website_enabled(kids, b, false)?;
            library.set_collection_website_enabled(movies, b, false)?;
            assert!(!scope_urls(library, SearchScope::AllCollections)
                .contains(&"https://b.example/".to_owned()));
            Ok(())
        });
    }

    #[test]
    fn all_sources_scope_ignores_collection_switches_and_lists_loose_websites_last() {
        with_library("scope-all-sources", |library| {
            let (movies, kids) = scoped_fixture(library)?;
            let a = website_id(library, "https://a.example/");
            library.set_collection_website_enabled(movies, a, false)?;
            let c = website_id(library, "https://c.example/");
            library.set_collection_website_enabled(kids, c, false)?;
            assert_eq!(
                scope_urls(library, SearchScope::AllSources),
                [
                    "https://c.example/",
                    "https://b.example/",
                    "https://a.example/",
                    "https://d.example/"
                ]
            );
            Ok(())
        });
    }

    #[test]
    fn switching_a_website_off_removes_it_from_every_scope() {
        with_library("scope-global-off", |library| {
            let (_, kids) = scoped_fixture(library)?;
            let c = website_id(library, "https://c.example/");
            let d = website_id(library, "https://d.example/");
            library.set_website_enabled(c, false)?;
            library.set_website_enabled(d, false)?;
            for scope in [
                SearchScope::AllSources,
                SearchScope::AllCollections,
                SearchScope::Collection(kids),
            ] {
                let urls = scope_urls(library, scope);
                assert!(
                    !urls.contains(&"https://c.example/".to_owned()),
                    "{scope:?}"
                );
                assert!(
                    !urls.contains(&"https://d.example/".to_owned()),
                    "{scope:?}"
                );
            }
            let listed = library.saved_websites()?;
            let c_listed = listed.iter().find(|site| site.id == c).unwrap();
            assert!(!c_listed.global_enabled);
            library.set_website_enabled(c, true)?;
            assert!(scope_urls(library, SearchScope::AllSources)
                .contains(&"https://c.example/".to_owned()));
            Ok(())
        });
    }

    #[test]
    fn saved_websites_start_switched_on() {
        with_library("scope-default-on", |library| {
            library.save_website("https://one.example/", "")?;
            library.bulk_save_websites(&[("https://two.example/".into(), String::new())], None)?;
            assert!(library
                .saved_websites()?
                .iter()
                .all(|site| site.global_enabled));
            Ok(())
        });
    }

    #[test]
    fn existing_saved_websites_are_switched_on_after_upgrade() {
        let path = temp_library_path("scope-upgrade");
        let result = (|| -> Result<()> {
            drop(Library::open(&path)?);
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE old_websites AS SELECT id,url,label,search_url FROM saved_websites;
                 DROP TABLE saved_websites;
                 ALTER TABLE old_websites RENAME TO saved_websites;
                 INSERT INTO saved_websites(id,url,label) VALUES(7,'https://old.example/','Old');",
            )?;
            drop(db);
            let library = Library::open(&path)?;
            assert_eq!(
                scope_urls(&library, SearchScope::AllSources),
                ["https://old.example/"]
            );
            Ok(())
        })();
        remove_library(&path);
        result.unwrap();
    }

    #[test]
    fn scope_site_ids_limit_recipes_only_for_collection_scopes() {
        with_library("scope-site-ids", |library| {
            let item = Item {
                id: "fixture".into(),
                title: "Test film".into(),
                url: "https://archive.org/details/fixture".into(),
                thumb: None,
                duration: None,
                tags: Vec::new(),
                parent: None,
            };
            let key = library.save(&crate::recipe::bundled(), &[item])?[0].key;
            library.create_collection("Empty")?;
            library.create_collection("Films")?;
            let empty = collection_id(library, "Empty");
            let films = collection_id(library, "Films");
            library.collection_item(films, key, true)?;
            assert_eq!(library.scope_site_ids(SearchScope::AllSources)?, None);
            assert_eq!(
                library.scope_site_ids(SearchScope::AllCollections)?,
                Some(vec!["internet-archive".to_owned()])
            );
            assert_eq!(
                library.scope_site_ids(SearchScope::Collection(empty))?,
                Some(Vec::new())
            );
            Ok(())
        });
    }

    #[test]
    fn manual_website_addresses_are_normalized_and_validated() -> Result<()> {
        let library = Library(Connection::open_in_memory()?);
        library.0.execute_batch(
            "CREATE TABLE saved_websites (id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, label TEXT NOT NULL, search_url TEXT, enabled INTEGER NOT NULL DEFAULT 1);",
        )?;
        assert!(library.save_website(" Example.org/catalog ", "")?);
        assert!(!library.save_website("https://example.org/catalog", "Duplicate name")?);
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://user:pass@example.org",
            "example.org/a b",
        ] {
            assert!(library.save_website(bad, "").is_err(), "{bad}");
        }
        let saved = library.saved_websites()?;
        assert_eq!(saved.len(), 1);
        let site = library.saved_website(saved[0].id)?;
        assert_eq!(site.url, "https://example.org/catalog");
        assert_eq!(site.label, "example.org");
        library.remove_website(site.id)?;
        assert!(library.saved_websites()?.is_empty());
        Ok(())
    }

    #[test]
    fn collection_membership_survives_restart_and_can_be_removed() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mediadesk-collections-{}-{unique}.db",
            std::process::id()
        ));
        let result = (|| -> Result<()> {
            let mut library = Library::open(&path)?;
            let item = Item {
                id: "fixture".into(),
                title: "Test film".into(),
                url: "https://archive.org/details/fixture".into(),
                thumb: None,
                duration: None,
                tags: Vec::new(),
                parent: None,
            };
            let key = library.save(&crate::recipe::bundled(), &[item])?[0].key;
            library.create_collection("Watch later")?;
            let collection = library.collections()?[0].id;
            library.collection_item(collection, key, true)?;
            drop(library);

            let library = Library::open(&path)?;
            assert_eq!(
                library.collection_entries(collection)?[0].title,
                "Test film"
            );
            library.collection_item(collection, key, false)?;
            drop(library);

            let library = Library::open(&path)?;
            assert!(library.collection_entries(collection)?.is_empty());
            assert_eq!(library.open_item(key)?.title, "Test film");
            Ok(())
        })();
        if path.is_file() {
            std::fs::remove_file(path).unwrap();
        }
        result.unwrap();
    }

    #[test]
    fn pagination_reaches_all_201_favorites_and_history_without_duplicates() -> Result<()> {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mediadesk-pagination-{}-{unique}.db",
            std::process::id()
        ));
        let result = (|| -> Result<()> {
            let mut library = Library::open(&path)?;
            let recipe = crate::recipe::bundled();
            let items: Vec<Item> = (0..201)
                .map(|i| Item {
                    id: format!("item-{i:03}"),
                    title: format!("Film {i:03}"),
                    url: format!("https://archive.org/details/item-{i:03}"),
                    thumb: None,
                    duration: None,
                    tags: vec!["classic".into()],
                    parent: None,
                })
                .collect();
            let saved = library.save(&recipe, &items)?;
            for entry in &saved {
                library.favorite(entry.key, true)?;
                library.record_open(entry.key)?;
            }
            for view in ["favorites", "history", "saved"] {
                let (page1, more1) = library.entries(view, "", 0, None)?;
                assert_eq!(page1.len(), 200);
                assert!(more1);
                let (page2, more2) = library.entries(view, "", page1.len(), None)?;
                assert_eq!(page2.len(), 1);
                assert!(!more2);
                let mut keys: Vec<i64> = page1.iter().chain(page2.iter()).map(|e| e.key).collect();
                keys.sort_unstable();
                keys.dedup();
                assert_eq!(keys.len(), 201);
            }
            // Verify FTS search works
            let (fts, more) = library.entries("saved", "Film 042", 0, None)?;
            assert_eq!(fts.len(), 1);
            assert_eq!(fts[0].title, "Film 042");
            assert!(!more);

            // Verify collection-filtered saved search and collection websites
            assert!(library.create_collection("Docs")?);
            let cid = library.collections()?[0].id;
            library.collection_item(cid, fts[0].key, true)?;
            let (col_all, _) = library.entries("saved", "", 0, Some(cid))?;
            assert_eq!(col_all.len(), 1);
            assert_eq!(col_all[0].title, "Film 042");
            let (col_hit, _) = library.entries("saved", "042", 0, Some(cid))?;
            assert_eq!(col_hit.len(), 1);
            let (col_miss, _) = library.entries("saved", "043", 0, Some(cid))?;
            assert!(col_miss.is_empty());
            let (added, linked) = library.save_website_in_collection(
                "https://docs.example.org",
                "Doc Hub",
                Some(cid),
            )?;
            assert!(added && linked);
            let sites = library.collection_websites(cid)?;
            assert_eq!(sites.len(), 1);
            assert_eq!(sites[0].label, "Doc Hub");
            assert_eq!(sites[0].collections, vec!["Docs".to_owned()]);
            assert!(sites[0].enabled);

            // Toggle website off in collection + bulk import
            library.set_collection_website_enabled(cid, sites[0].id, false)?;
            let sites_after = library.collection_websites(cid)?;
            assert!(!sites_after[0].enabled);

            let (added_count, skipped_count) = library.bulk_save_websites(
                &[
                    ("https://one.example.org".into(), "One".into()),
                    ("https://two.example.org".into(), "".into()),
                    ("javascript:alert(1)".into(), "Bad".into()),
                ],
                Some(cid),
            )?;
            assert_eq!(added_count, 2);
            assert_eq!(skipped_count, 1);
            assert_eq!(library.collection_websites(cid)?.len(), 3);

            library.set_all_collection_websites_enabled(cid, false)?;
            assert!(library.collection_websites(cid)?.iter().all(|s| !s.enabled));
            library.set_all_collection_websites_enabled(cid, true)?;
            assert!(library.collection_websites(cid)?.iter().all(|s| s.enabled));

            let first_site_id = library.collection_websites(cid)?[0].id;
            assert!(library
                .set_website_search_url(first_site_id, Some("https://one.example.org/search"))
                .is_err());
            library.set_website_search_url(
                first_site_id,
                Some("https://one.example.org/search?q={q}"),
            )?;
            assert_eq!(
                library.saved_website(first_site_id)?.search_url.as_deref(),
                Some("https://one.example.org/search?q={q}")
            );
            Ok(())
        })();
        for suffix in ["", "-wal", "-shm"] {
            let file = PathBuf::from(format!("{}{suffix}", path.display()));
            if file.is_file() {
                let _ = std::fs::remove_file(file);
            }
        }
        result
    }

    #[test]
    fn playback_completion_records_even_when_position_resets_to_zero() -> Result<()> {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mediadesk-completion-{}-{unique}.db",
            std::process::id()
        ));
        let result = (|| -> Result<()> {
            let mut library = Library::open(&path)?;
            let item = Item {
                id: "ended-film".into(),
                title: "Ended Film".into(),
                url: "https://archive.org/details/ended-film".into(),
                thumb: None,
                duration: None,
                tags: Vec::new(),
                parent: None,
            };
            let key = library.save(&crate::recipe::bundled(), &[item])?[0].key;
            library.record_open(key)?;
            library.record_playback(key, 0.0, true)?;
            let (history, _) = library.entries("history", "", 0, None)?;
            assert_eq!(history.len(), 1);
            assert!(history[0].completed);

            // History removal and clearing
            library.remove_history(key)?;
            assert!(library.entries("history", "", 0, None)?.0.is_empty());
            library.record_open(key)?;
            library.clear_history()?;
            assert!(library.entries("history", "", 0, None)?.0.is_empty());

            // Collection duplicate, rename, delete
            assert!(library.create_collection("Sci-Fi")?);
            assert!(!library.create_collection("Sci-Fi")?);
            let id = library.collections()?[0].id;
            assert!(library.rename_collection(id, "Science Fiction")?);
            assert_eq!(library.collections()?[0].name, "Science Fiction");
            library.delete_collection(id)?;
            assert!(library.collections()?.is_empty());
            Ok(())
        })();
        for suffix in ["", "-wal", "-shm"] {
            let file = PathBuf::from(format!("{}{suffix}", path.display()));
            if file.is_file() {
                let _ = std::fs::remove_file(file);
            }
        }
        result
    }
}
