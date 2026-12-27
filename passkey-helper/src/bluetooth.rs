//! Whether Bluetooth can be used on macOS. `pxp` only notices a permission that
//! was refused earlier. With Bluetooth off, or refused just now, its scan would
//! find nothing until time runs out.

use std::time::Duration;

use btleplug::api::{Central as _, CentralState, Manager as _};
use btleplug::platform::{Adapter, Manager};
use objc2_core_bluetooth::{CBManager, CBManagerAuthorization};
use tokio::time::{sleep, timeout};

use crate::Failure;

/// How long the user gets to answer macOS's question.
const PERMISSION: Duration = Duration::from_secs(90);
/// How long the state may stay unknown once Bluetooth is allowed.
const POWER: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);

/// The permission, or nothing if macOS hasn't asked yet. Never asks.
fn allowed() -> Option<bool> {
    // SAFETY: a class property without preconditions.
    let status = unsafe { CBManager::authorization_class() };
    (status != CBManagerAuthorization::NotDetermined)
        .then_some(status == CBManagerAuthorization::AllowedAlways)
}

/// Whether Bluetooth is on, or nothing if that isn't known yet.
fn on(state: CentralState) -> Option<bool> {
    match state {
        CentralState::PoweredOn => Some(true),
        CentralState::PoweredOff => Some(false),
        CentralState::Unknown => None,
    }
}

/// Waits until Bluetooth is allowed, which macOS asks the first time, and on.
/// The adapter is to be kept while the phone is looked for.
pub async fn ready() -> Result<Adapter, Failure> {
    let opened = timeout(PERMISSION, async {
        // Listing the adapters is what makes macOS ask.
        let manager = Manager::new().await.ok()?;
        let adapter = manager.adapters().await.ok()?.into_iter().next()?;
        loop {
            match allowed() {
                Some(allowed) => return allowed.then_some(adapter),
                None => sleep(POLL).await,
            }
        }
    });
    let adapter = opened.await.ok().flatten().ok_or(Failure::BLUETOOTH)?;
    let powered = timeout(POWER, async {
        loop {
            match adapter.adapter_state().await.map(on) {
                Ok(Some(on)) => return on,
                Ok(None) => sleep(POLL).await,
                Err(_) => return false,
            }
        }
    });
    match powered.await {
        Ok(true) => Ok(adapter),
        _ => Err(Failure::BLUETOOTH),
    }
}
