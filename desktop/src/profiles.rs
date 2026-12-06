use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    num::NonZeroU32,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const PROFILES_FILE: &str = "profiles.json";
const PBKDF2_ITERATIONS: u32 = 100_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub pin_salt: Option<String>,
    #[serde(default)]
    pub pin_hash: Option<String>,
}

impl Profile {
    pub fn has_pin(&self) -> bool {
        self.pin_salt.is_some() && self.pin_hash.is_some()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PublicProfile {
    pub id: String,
    pub name: String,
    pub color: String,
    pub locked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileStore {
    pub active: String,
    pub profiles: Vec<Profile>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        Self {
            active: "default".into(),
            profiles: vec![Profile {
                id: "default".into(),
                name: "Default".into(),
                color: "#34d399".into(),
                pin_salt: None,
                pin_hash: None,
            }],
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn from_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        out.push(u8::from_str_radix(&hex[i..i + 2], 16).ok()?);
    }
    Some(out)
}

fn validate_pin(pin: &str) -> Result<(), String> {
    let len = pin.chars().count();
    if !(4..=32).contains(&len) || pin.chars().any(char::is_control) {
        return Err("PIN / passcode must be 4–32 characters".into());
    }
    Ok(())
}

fn hash_pin(pin: &str) -> Result<(String, String), String> {
    validate_pin(pin)?;
    let rng = SystemRandom::new();
    let mut salt = [0u8; SALT_LEN];
    rng.fill(&mut salt)
        .map_err(|_| "Could not generate random salt".to_owned())?;
    let mut hash = [0u8; HASH_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERATIONS).unwrap(),
        &salt,
        pin.as_bytes(),
        &mut hash,
    );
    Ok((to_hex(&salt), to_hex(&hash)))
}

fn verify_pin_hash(pin: &str, salt_hex: &str, hash_hex: &str) -> bool {
    let (Some(salt), Some(hash)) = (from_hex(salt_hex), from_hex(hash_hex)) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERATIONS).unwrap(),
        &salt,
        pin.as_bytes(),
        &hash,
    )
    .is_ok()
}

fn sanitize_color(color: &str) -> String {
    let trimmed = color.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        trimmed.to_ascii_lowercase()
    } else {
        "#34d399".into()
    }
}

fn validate_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > 40 || trimmed.chars().any(char::is_control) {
        return Err("User name must be 1–40 characters".into());
    }
    Ok(trimmed.to_owned())
}

impl ProfileStore {
    pub fn load(data: &Path) -> Self {
        let path = data.join(PROFILES_FILE);
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let Ok(mut store) = serde_json::from_str::<Self>(&text) else {
            return Self::default();
        };
        if store.profiles.is_empty() {
            return Self::default();
        }
        if !store.profiles.iter().any(|p| p.id == store.active) {
            store.active = store.profiles[0].id.clone();
        }
        store
    }

    pub fn save(&self, data: &Path) -> io::Result<()> {
        fs::create_dir_all(data)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = data.join(format!(".profiles-{}-{nanos}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let saved = (|| -> io::Result<()> {
            let mut bytes = serde_json::to_vec_pretty(self)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            bytes.push(b'\n');
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, data.join(PROFILES_FILE))
        })();
        if saved.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        saved
    }

    pub fn db_path(data: &Path, id: &str) -> io::Result<PathBuf> {
        if id == "default" {
            fs::create_dir_all(data)?;
            Ok(data.join("library.db"))
        } else {
            let dir = data.join("profiles").join(id);
            fs::create_dir_all(&dir)?;
            Ok(dir.join("library.db"))
        }
    }

    pub fn webkit_dir(data: &Path, id: &str) -> PathBuf {
        if id == "default" {
            data.join("webkit")
        } else {
            data.join("profiles").join(id).join("webkit")
        }
    }

    pub fn active_profile(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|p| p.id == self.active)
            .unwrap_or(&self.profiles[0])
    }

    pub fn find(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn public_list(&self) -> Vec<PublicProfile> {
        self.profiles
            .iter()
            .map(|p| PublicProfile {
                id: p.id.clone(),
                name: p.name.clone(),
                color: p.color.clone(),
                locked: p.has_pin(),
            })
            .collect()
    }

    pub fn create(
        &mut self,
        name: &str,
        color: &str,
        pin: Option<&str>,
    ) -> Result<Profile, String> {
        if self.profiles.len() >= 16 {
            return Err("Maximum of 16 user profiles reached".into());
        }
        let name = validate_name(name)?;
        if self
            .profiles
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&name))
        {
            return Err("A user with that name already exists".into());
        }
        let (pin_salt, pin_hash) = match pin.filter(|s| !s.is_empty()) {
            Some(pin) => {
                let (s, h) = hash_pin(pin)?;
                (Some(s), Some(h))
            }
            None => (None, None),
        };
        let base_slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(24)
            .collect();
        let base_slug = base_slug.trim_matches('-');
        let base_slug = if base_slug.is_empty() {
            "user"
        } else {
            base_slug
        };
        let mut id = base_slug.to_owned();
        let mut suffix = 2u32;
        while id == "default" || self.profiles.iter().any(|p| p.id == id) {
            id = format!("{base_slug}-{suffix}");
            suffix += 1;
        }
        let profile = Profile {
            id,
            name,
            color: sanitize_color(color),
            pin_salt,
            pin_hash,
        };
        self.profiles.push(profile.clone());
        Ok(profile)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), String> {
        let name = validate_name(name)?;
        if self
            .profiles
            .iter()
            .any(|p| p.id != id && p.name.eq_ignore_ascii_case(&name))
        {
            return Err("A user with that name already exists".into());
        }
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("User not found")?;
        profile.name = name;
        Ok(())
    }

    pub fn delete(&mut self, data: &Path, id: &str) -> Result<(), String> {
        if id == "default" {
            return Err("The Default user cannot be deleted".into());
        }
        if self.profiles.len() <= 1 {
            return Err("Cannot delete the only user".into());
        }
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or("User not found")?;
        self.profiles.remove(idx);
        if self.active == id {
            self.active = self.profiles[0].id.clone();
        }
        let dir = data.join("profiles").join(id);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(dir);
        }
        Ok(())
    }

    pub fn verify_pin(&self, id: &str, pin: &str) -> bool {
        let Some(profile) = self.find(id) else {
            return false;
        };
        match (&profile.pin_salt, &profile.pin_hash) {
            (Some(salt), Some(hash)) => verify_pin_hash(pin, salt, hash),
            _ => true,
        }
    }

    pub fn set_pin(
        &mut self,
        id: &str,
        current_pin: Option<&str>,
        new_pin: Option<&str>,
    ) -> Result<(), String> {
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("User not found")?;
        if let (Some(salt), Some(hash)) = (&profile.pin_salt, &profile.pin_hash) {
            let supplied = current_pin.unwrap_or("");
            if !verify_pin_hash(supplied, salt, hash) {
                return Err("Current PIN is incorrect".into());
            }
        }
        match new_pin.filter(|s| !s.is_empty()) {
            Some(pin) => {
                let (salt, hash) = hash_pin(pin)?;
                profile.pin_salt = Some(salt);
                profile.pin_hash = Some(hash);
            }
            None => {
                profile.pin_salt = None;
                profile.pin_hash = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_creation_isolation_and_pin_lock() {
        let dir =
            std::env::temp_dir().join(format!("mediadesk-profiles-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = ProfileStore::load(&dir);
        assert_eq!(store.active, "default");
        assert!(!store.active_profile().has_pin());

        let guest = store.create("Alex", "#818cf8", Some("1234")).unwrap();
        assert_eq!(guest.id, "alex");
        assert!(guest.has_pin());
        assert!(store.verify_pin("alex", "1234"));
        assert!(!store.verify_pin("alex", "9999"));

        // Separate DB paths
        assert_eq!(
            ProfileStore::db_path(&dir, "default").unwrap(),
            dir.join("library.db")
        );
        assert_eq!(
            ProfileStore::db_path(&dir, "alex").unwrap(),
            dir.join("profiles/alex/library.db")
        );

        // Save and reload
        store.save(&dir).unwrap();
        let mut reloaded = ProfileStore::load(&dir);
        assert_eq!(reloaded.profiles.len(), 2);
        assert!(reloaded.verify_pin("alex", "1234"));

        // Changing/removing PIN requires current PIN
        assert!(reloaded.set_pin("alex", Some("0000"), None).is_err());
        assert!(reloaded.set_pin("alex", Some("1234"), None).is_ok());
        assert!(!reloaded.find("alex").unwrap().has_pin());

        // Cannot delete default, can delete alex
        assert!(reloaded.delete(&dir, "default").is_err());
        assert!(reloaded.delete(&dir, "alex").is_ok());
        assert_eq!(reloaded.profiles.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
