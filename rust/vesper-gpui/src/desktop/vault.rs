//! Linux Secret Service. Never fall back to a cleartext file or silently rekey a workspace.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use vesper_desktop::secrets::{SecretStore, SecretToolStore};

const LOGIN: &str = "gpui-session-v1";
const KEY: &str = "gpui-workspace-v1";

fn load(store: &dyn SecretStore, existing: bool) -> Result<([u8; 32], Option<Login>)> {
    let get = |name| store.get(name).map_err(|_| KEY_ERROR);
    let saved = get(LOGIN)?;
    let key = match get(KEY)? {
        Some(raw) => STANDARD
            .decode(raw.trim())
            .map_err(|_| KEY_ERROR)?
            .try_into()
            .map_err(|_| KEY_ERROR)?,
        None if existing || saved.is_some() => return Err(KEY_ERROR),
        None => {
            let mut bytes = [0; 32];
            SystemRandom::new()
                .fill(&mut bytes)
                .map_err(|_| KEY_ERROR)?;
            let encoded = STANDARD.encode(bytes);
            store.set(KEY, &encoded).map_err(|_| KEY_ERROR)?;
            if get(KEY)?.as_deref() != Some(&encoded) {
                return Err(KEY_ERROR);
            }
            bytes
        }
    };
    let login = saved
        .map(|s| serde_json::from_str::<Login>(&s).map_err(|_| KEY_ERROR))
        .transpose()?
        .filter(Login::valid);
    Ok((key, login))
}

pub fn unlock() -> Result<([u8; 32], Option<Login>)> {
    let root = directory().ok_or(KEY_ERROR)?;
    let existing = match fs::read_dir(root) {
        Ok(mut entries) => {
            entries.any(|e| e.is_err() || e.is_ok_and(|e| e.file_name() != "window.json"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(_) => return Err(KEY_ERROR),
    };
    load(&SecretToolStore::default(), existing)
}

fn save(store: &dyn SecretStore, login: &Login) -> Result<()> {
    if !login.valid() {
        return Err(KEY_ERROR);
    }
    store
        .set(LOGIN, &serde_json::to_string(login).map_err(|_| KEY_ERROR)?)
        .map_err(|_| KEY_ERROR)
}

pub fn remember(login: &Login) -> Result<()> {
    save(&SecretToolStore::default(), login)
}

pub fn forget() -> Result<()> {
    let store = SecretToolStore::default();
    if store.get(LOGIN).map_err(|_| KEY_ERROR)?.is_some() {
        store
            .delete(LOGIN)
            .map_err(|_| "Unlock Secret Service and retry sign out.")?;
    }
    Ok(())
}

fn profile_key(profile_id: &str) -> String {
    format!("server-profile-token:{profile_id}")
}

pub fn save_profile_token(profile_id: &str, token: &str) -> Result<()> {
    if profile_id.is_empty() || token.is_empty() {
        return Err(KEY_ERROR);
    }
    if let Some(path) = super::profiles::scratch_tokens_path() {
        return super::profiles::write_scratch_token(&path, profile_id, token)
            .map_err(|_| KEY_ERROR);
    }
    SecretToolStore::default()
        .set(&profile_key(profile_id), token)
        .map_err(|_| KEY_ERROR)
}

pub fn load_profile_token(profile_id: &str) -> Result<Option<String>> {
    if profile_id.is_empty() {
        return Ok(None);
    }
    if let Some(path) = super::profiles::scratch_tokens_path() {
        return Ok(super::profiles::read_scratch_token(&path, profile_id));
    }
    SecretToolStore::default()
        .get(&profile_key(profile_id))
        .map(|opt| opt.filter(|s| !s.is_empty()))
        .map_err(|_| KEY_ERROR)
}

pub fn delete_profile_token(profile_id: &str) -> Result<()> {
    if profile_id.is_empty() {
        return Ok(());
    }
    if let Some(path) = super::profiles::scratch_tokens_path() {
        return super::profiles::remove_scratch_token(&path, profile_id).map_err(|_| KEY_ERROR);
    }
    let store = SecretToolStore::default();
    let key = profile_key(profile_id);
    if store.get(&key).map_err(|_| KEY_ERROR)?.is_some() {
        store
            .delete(&key)
            .map_err(|_| "Unlock Secret Service and retry removing the profile.")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_desktop::secrets::InMemorySecretStore;
    #[test]
    fn secret_service_round_trip_and_account_removal_preserve_the_draft_key() {
        let store = InMemorySecretStore::new();
        assert!(load(&store, true).is_err());
        let (key, login) = load(&store, false).unwrap();
        assert!(login.is_none());
        let mut user = Login {
            profile: Profile {
                url: "https://example.org".into(),
                auth: AuthConfig::NoAuth,
                ..Default::default()
            },
            user: "casey".into(),
        };
        assert!(save(&store, &user).is_err());
        user.profile.auth = AuthConfig::Bearer {
            token: "fixture".into(),
        };
        save(&store, &user).unwrap();
        let (same, session) = load(&store, true).unwrap();
        assert_eq!(same, key);
        assert_eq!(session.unwrap().identity(), user.identity());
        store.delete(LOGIN).unwrap();
        let (same, session) = load(&store, true).unwrap();
        assert_eq!(same, key);
        assert!(session.is_none());
        store.set(KEY, "damaged").unwrap();
        assert!(load(&store, false).is_err());
        assert_eq!(store.get(KEY).unwrap().unwrap(), "damaged");
    }
}
