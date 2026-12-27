//! Each account has its own sealed file. The signed Mac host supplies shipping sessions.
use gpui::{App, Bounds, Pixels, WindowBounds, point, px, size};
use ring::{
    aead, digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use vesper_transport::{AuthConfig, Profile};

const MAX_BYTES: usize = 32 * 1024 * 1024;
type Result<T> = std::result::Result<T, &'static str>;
const READ_ERROR: &str = "Couldn’t unlock saved drafts. The original file was preserved.";
const WRITE_ERROR: &str = "Couldn’t save your session. Keep this window open and retry.";
#[cfg(target_os = "linux")]
pub const KEY_ERROR: &str = "Secret Service unavailable. Sign-in and drafts will stay in memory.";
#[cfg(target_os = "macos")]
pub const KEY_ERROR: &str = "Keychain unavailable. Sign-in and drafts will stay in memory.";

#[derive(Clone, Serialize, Deserialize)]
pub struct Login {
    pub profile: Profile,
    pub user: String,
}

impl Login {
    pub fn valid(&self) -> bool {
        !self.user.is_empty()
            && crate::live::origin(&self.profile.url).is_ok()
            && matches!(&self.profile.auth,AuthConfig::Cookie{token,..}|AuthConfig::Bearer{token} if !token.is_empty())
    }
    pub fn identity(&self) -> String {
        format!(
            "{}\n{}",
            crate::live::origin(&self.profile.url).unwrap_or_default(),
            self.user
        )
    }
}

#[cfg(target_os = "macos")]
mod vault {
    use super::*;
    use security_framework::passwords::{
        PasswordOptions, delete_generic_password, generic_password, set_generic_password,
    };
    #[cfg(not(test))]
    fn service() -> &'static str {
        if crate::shell::host::managed() {
            "com.vesper.mac.gpui"
        } else {
            "dev.vesper.gpui.local"
        }
    }
    #[cfg(test)]
    fn service() -> &'static str {
        static NAME: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let mut id = [0; 16];
            SystemRandom::new().fill(&mut id).unwrap();
            format!("dev.vesper.gpui.temporary.{:032x}", u128::from_ne_bytes(id))
        });
        &NAME
    }
    const LOGIN: &str = "browser-session-v1";
    fn get(account: &str) -> Result<Option<Vec<u8>>> {
        match generic_password(PasswordOptions::new_generic_password(service(), account)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err(KEY_ERROR),
        }
    }
    pub fn unlock() -> Result<([u8; 32], Option<Login>)> {
        let key = match get("workspace-key-v1")? {
            Some(raw) => raw.try_into().map_err(|_| KEY_ERROR)?,
            None => {
                let mut key = [0; 32];
                SystemRandom::new().fill(&mut key).map_err(|_| KEY_ERROR)?;
                set_generic_password(service(), "workspace-key-v1", &key).map_err(|_| KEY_ERROR)?;
                key
            }
        };
        let login = get(LOGIN)?
            .map(|bytes| serde_json::from_slice::<Login>(&bytes).map_err(|_| KEY_ERROR))
            .transpose()?;
        Ok((key, login.filter(Login::valid)))
    }
    pub fn remember(login: &Login) -> Result<()> {
        if !login.valid() {
            return Err(KEY_ERROR);
        }
        let bytes = serde_json::to_vec(login).map_err(|_| KEY_ERROR)?;
        set_generic_password(service(), LOGIN, &bytes).map_err(|_| KEY_ERROR)
    }
    pub fn forget() -> Result<()> {
        match delete_generic_password(service(), LOGIN) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err("Could not remove the saved sign-in from Keychain."),
        }
    }
    fn profile_service() -> &'static str {
        #[cfg(not(test))]
        if crate::shell::host::managed() {
            return "com.vesper.desktop.server-profiles";
        }
        service()
    }
    pub fn save_profile_token(profile_id: &str, token: &str) -> Result<()> {
        if profile_id.is_empty() || token.is_empty() {
            return Err(KEY_ERROR);
        }
        if let Some(path) = super::profiles::scratch_tokens_path() {
            return super::profiles::write_scratch_token(&path, profile_id, token)
                .map_err(|_| KEY_ERROR);
        }
        set_generic_password(profile_service(), profile_id, token.as_bytes()).map_err(|_| KEY_ERROR)
    }
    pub fn load_profile_token(profile_id: &str) -> Result<Option<String>> {
        if profile_id.is_empty() {
            return Ok(None);
        }
        if let Some(path) = super::profiles::scratch_tokens_path() {
            return Ok(super::profiles::read_scratch_token(&path, profile_id));
        }
        match generic_password(PasswordOptions::new_generic_password(
            profile_service(),
            profile_id,
        )) {
            Ok(bytes) => Ok(String::from_utf8(bytes).ok().filter(|s| !s.is_empty())),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err(KEY_ERROR),
        }
    }
    pub fn delete_profile_token(profile_id: &str) -> Result<()> {
        if profile_id.is_empty() {
            return Ok(());
        }
        if let Some(path) = super::profiles::scratch_tokens_path() {
            return super::profiles::remove_scratch_token(&path, profile_id).map_err(|_| KEY_ERROR);
        }
        match delete_generic_password(profile_service(), profile_id) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err("Could not remove the saved server token from Keychain."),
        }
    }
    #[cfg(test)]
    #[test]
    #[ignore = "Requires an unlocked macOS Keychain. Uses and removes a unique test service."]
    fn isolated_keychain_round_trip() {
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_generic_password(service(), LOGIN);
                let _ = delete_generic_password(service(), "workspace-key-v1");
            }
        }
        let _cleanup = Cleanup;
        let (key, empty) = unlock().unwrap();
        assert!(empty.is_none());
        let profile = Profile {
            url: "https://example.invalid".into(),
            auth: AuthConfig::Bearer {
                token: "fixture".into(),
            },
            ..Default::default()
        };
        let login = Login {
            user: "isolated-test".into(),
            profile,
        };
        remember(&login).unwrap();
        let (again, saved) = unlock().unwrap();
        assert!(again == key && saved.unwrap().profile == login.profile);
        forget().unwrap();
        let (again, forgotten) = unlock().unwrap();
        assert!(again == key && forgotten.is_none());
        delete_generic_password(service(), "workspace-key-v1").unwrap();
        assert!(get("workspace-key-v1").unwrap().is_none());
    }
}
pub mod profiles;
#[cfg(target_os = "linux")]
mod vault;

pub use vault::{delete_profile_token, forget, load_profile_token, remember, save_profile_token};

fn directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VESPER_USER_DATA_DIR").filter(|s| !s.is_empty()) {
        let dir = PathBuf::from(dir);
        return dir.is_absolute().then(|| dir.join("gpui"));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if !home.is_absolute() {
        return None;
    }
    #[cfg(target_os = "macos")]
    let dir = home.join(if crate::shell::host::managed() {
        "Library/Application Support/vesper-desktop/gpui"
    } else {
        "Library/Application Support/dev.vesper.gpui.local"
    });
    #[cfg(target_os = "linux")]
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"))
        .join("vesper-gpui");
    Some(dir)
}

fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let saved = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if saved.is_err() {
        let _ = fs::remove_file(temp);
    }
    saved
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    key: aead::LessSafeKey,
}
impl Store {
    pub fn load() -> Result<(Self, Option<Login>)> {
        if std::env::var_os("VESPER_USER_DATA_DIR").is_some_and(|v| !v.is_empty()) {
            let secret = std::env::var("VESPER_SCRATCH_SECRETS_KEY")
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or(KEY_ERROR)?;
            let key = digest::digest(&digest::SHA256, secret.as_bytes());
            return Ok((
                Self::new(
                    directory().ok_or(KEY_ERROR)?,
                    key.as_ref().try_into().unwrap(),
                )?,
                None,
            ));
        }
        let (key, login) = vault::unlock()?;
        Ok((Self::new(directory().ok_or(KEY_ERROR)?, key)?, login))
    }
    pub fn new(root: PathBuf, key: [u8; 32]) -> Result<Self> {
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key).map_err(|_| KEY_ERROR)?;
        Ok(Self {
            root,
            key: aead::LessSafeKey::new(key),
        })
    }
    fn path(&self, scope: &str) -> PathBuf {
        let hash = digest::digest(&digest::SHA256, scope.as_bytes());
        let name: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        self.root.join(format!("{name}.workspace"))
    }
    pub fn remove(&self, scope: &str) {
        let _ = std::fs::remove_file(self.path(scope));
    }
    pub fn write(&self, scope: &str, mut bytes: Vec<u8>) -> Result<()> {
        if bytes.len() > MAX_BYTES {
            return Err(WRITE_ERROR);
        }
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| WRITE_ERROR)?;
        self.key
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(scope.as_bytes()),
                &mut bytes,
            )
            .map_err(|_| WRITE_ERROR)?;
        bytes.extend_from_slice(&nonce);
        atomic(&self.path(scope), &bytes).map_err(|_| WRITE_ERROR)
    }
    pub fn read(&self, scope: &str) -> Result<Option<Vec<u8>>> {
        let f = match fs::File::open(self.path(scope)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(READ_ERROR),
        };
        let mut bytes = Vec::new();
        f.take((MAX_BYTES + 29) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| READ_ERROR)?;
        if !(28..=MAX_BYTES + 28).contains(&bytes.len()) {
            return Err(READ_ERROR);
        }
        let at = bytes.len() - 12;
        let (ciphertext, nonce) = bytes.split_at_mut(at);
        let data = self
            .key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| READ_ERROR)?,
                aead::Aad::from(scope.as_bytes()),
                ciphertext,
            )
            .map_err(|_| READ_ERROR)?;
        Ok(Some(data.to_vec()))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
    fullscreen: bool,
}
impl Frame {
    pub fn from(bounds: WindowBounds) -> Self {
        let b = bounds.get_bounds();
        Self {
            x: b.origin.x.into(),
            y: b.origin.y.into(),
            width: b.size.width.into(),
            height: b.size.height.into(),
            maximized: matches!(bounds, WindowBounds::Maximized(_)),
            fullscreen: matches!(bounds, WindowBounds::Fullscreen(_)),
        }
    }
    pub fn save(self) {
        if let Some(dir) = directory()
            && let Ok(bytes) = serde_json::to_vec(&self)
        {
            let _ = atomic(&dir.join("window.json"), &bytes);
        }
    }
    #[cfg(test)]
    fn fit(&self, screen: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        self.fit_min(screen, 700., 480.)
    }
    pub fn fit_min(
        &self,
        screen: Bounds<Pixels>,
        min_width: f32,
        min_height: f32,
    ) -> Option<Bounds<Pixels>> {
        let width = px(self.width).max(px(min_width)).min(screen.size.width);
        let height = px(self.height).max(px(min_height)).min(screen.size.height);
        let center = point(
            px(self.x + self.width * 0.5),
            px(self.y + self.height * 0.5),
        );
        if !screen.contains(&center) {
            return None;
        }
        let x = px(self.x).clamp(screen.left(), screen.right() - width);
        let y = px(self.y).clamp(screen.top(), screen.bottom() - height);
        Some(Bounds::new(point(x, y), size(width, height)))
    }
    pub fn restore_bounds(
        &self,
        cx: &App,
        min_width: f32,
        min_height: f32,
    ) -> Option<WindowBounds> {
        let b = cx
            .displays()
            .iter()
            .find_map(|screen| self.fit_min(screen.bounds(), min_width, min_height))?;
        Some(if self.fullscreen {
            WindowBounds::Fullscreen(b)
        } else if self.maximized {
            WindowBounds::Maximized(b)
        } else {
            WindowBounds::Windowed(b)
        })
    }
    pub fn restore(cx: &App) -> Option<WindowBounds> {
        let data = fs::read(directory()?.join("window.json")).ok()?;
        let frame: Self = serde_json::from_slice(&data).ok()?;
        frame.restore_bounds(cx, 700., 480.)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_cannot_be_read_as_a_different_user_or_after_tampering() {
        let dir = std::env::temp_dir().join(format!("gpui-seal-{}", std::process::id()));
        let store = Store::new(dir.clone(), [7; 32]).unwrap();
        store.write("one", b"private draft".to_vec()).unwrap();
        assert_eq!(store.read("one").unwrap().unwrap(), b"private draft");
        let encrypted = fs::read(store.path("one")).unwrap();
        assert!(!encrypted.windows(7).any(|w| w == b"private"));
        assert!(store.read("two").unwrap().is_none());
        fs::copy(store.path("one"), store.path("two")).unwrap();
        assert!(store.read("two").is_err());
        fs::write(store.path("one"), &encrypted[..13]).unwrap();
        assert!(store.read("one").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn unavailable_monitor_falls_back_and_partial_windows_are_clamped() {
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.)));
        let mut f = Frame::from(WindowBounds::Windowed(screen));
        f.x = 2000.;
        assert!(f.fit(screen).is_none());
        f.y = -20.;
        f.x = -80.;
        assert_eq!(f.fit(screen), Some(screen));
    }
}
