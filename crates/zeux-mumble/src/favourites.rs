//! The favourite servers of the official Mumble client, read from its database (never written
//! to), so they can be added here without typing them again.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Favourite {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub password: String,
}

/// The favourites in this computer's Mumble, by name; none without it.
pub fn favourites() -> Vec<Favourite> {
    // Mumble moved its database a few times: the one used last
    let newest = places().into_iter().filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p))).max();
    newest.and_then(|(_, p)| read(&p).ok()).unwrap_or_default()
}

fn places() -> Vec<PathBuf> {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let dirs: Vec<PathBuf> = if cfg!(windows) {
        ["LOCALAPPDATA", "APPDATA"].into_iter().filter_map(var).collect()
    } else {
        let home = var("HOME").unwrap_or_default();
        vec![var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")), var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))]
    };
    let mut v = Vec::new();
    for d in dirs {
        for folder in ["Mumble/Mumble", "Mumble"] {
            for file in ["mumble.sqlite", ".mumble.sqlite"] {
                v.push(d.join(folder).join(file));
            }
        }
    }
    v
}

fn read(path: &Path) -> rusqlite::Result<Vec<Favourite>> {
    use rusqlite::OpenFlags;
    let db = rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut q = db.prepare("SELECT name, hostname, port, password FROM servers ORDER BY name COLLATE NOCASE")?;
    let text = |r: &rusqlite::Row, i: usize| r.get::<_, Option<String>>(i).ok().flatten().unwrap_or_default().trim().to_string();
    let rows = q.query_map([], |r| {
        let port = r.get::<_, Option<i64>>(2).ok().flatten().unwrap_or_default();
        Ok(Favourite { name: text(r, 0), host: text(r, 1), port: u16::try_from(port).ok().filter(|p| *p > 0).unwrap_or(crate::DEFAULT_PORT), password: text(r, 3) })
    })?;
    Ok(rows.flatten().filter(|f| !f.host.is_empty()).map(|f| if f.name.is_empty() { Favourite { name: f.host.clone(), ..f } } else { f }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mumbles_database() {
        let path = std::env::temp_dir().join(format!("zeux-mumble-fav-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE servers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, hostname TEXT, port INTEGER DEFAULT 64738, username TEXT, password TEXT, url TEXT);
             INSERT INTO servers (name, hostname, port, username, password) VALUES ('zoo', 'zoo.example', 1234, 'me', 'pw'), (NULL, 'a.example', NULL, NULL, NULL), ('empty', '', 1, '', '');",
        )
        .unwrap();
        drop(db);
        let v = read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], Favourite { name: "a.example".into(), host: "a.example".into(), port: crate::DEFAULT_PORT, password: String::new() });
        assert_eq!((v[1].host.as_str(), v[1].port, v[1].password.as_str()), ("zoo.example", 1234, "pw"));
        assert!(read(Path::new("no/such/file")).is_err());
    }
}
