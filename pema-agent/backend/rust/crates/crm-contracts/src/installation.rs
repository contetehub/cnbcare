//! Process-wide installation clinic id (single-tenant installation, ST-A).
//!
//! Mirror of `pema_contracts.installation`.

use std::sync::RwLock;

use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the installation clinic id is not loaded: load clinic id at start-up")]
pub struct InstallationClinicNotLoadedError;

static INSTALLATION_CLINIC_ID: RwLock<Option<Uuid>> = RwLock::new(None);

/// Store the id of the single clinic of this installation (once at start-up).
pub fn set_installation_clinic_id(clinic_id: Uuid) {
    if let Ok(mut guard) = INSTALLATION_CLINIC_ID.write() {
        *guard = Some(clinic_id);
    }
}

/// Clear the stored installation clinic id.
pub fn reset_installation_clinic_id() {
    if let Ok(mut guard) = INSTALLATION_CLINIC_ID.write() {
        *guard = None;
    }
}

/// Return the loaded installation clinic id, or `None` if not loaded yet.
pub fn installation_clinic_id_or_none() -> Option<Uuid> {
    INSTALLATION_CLINIC_ID.read().ok().and_then(|g| *g)
}

/// Return the loaded installation clinic id, or an error if not loaded yet.
pub fn installation_clinic_id() -> Result<Uuid, InstallationClinicNotLoadedError> {
    installation_clinic_id_or_none().ok_or(InstallationClinicNotLoadedError)
}
