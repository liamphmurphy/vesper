//! Companion (iPhone) pairing, device tokens, network discovery and the
//! self-signed TLS certificate for the companion listener (port of
//! `server/internal/companion`).

mod auth;
mod network;
mod tls;

pub use auth::{
    BONJOUR_SERVICE_TYPE, CompanionDevice, CompanionError, DEVICE_TOKEN_PREFIX,
    PAIRING_CODE_PREFIX, PAIRING_CODE_TTL, PairingPayload, authenticate_device_token,
    encode_pairing_uri, is_owner_device_platform, mint_device_token, new_pairing_code,
    redeem_pairing_code, sanitize_companion_qr_platform, valid_device_token,
};
pub use network::{NetworkInfo, discover_network};
pub use tls::{TlsError, TlsMaterial, load_or_create_cert};
