#[cfg(any(test, target_os = "android"))]
pub(crate) const FINE_LOCATION: &str = "android.permission.ACCESS_FINE_LOCATION";

#[cfg(any(test, target_os = "android"))]
pub(crate) fn bluetooth_permissions(sdk: u32) -> &'static [&'static str] {
    if sdk >= 31 {
        &[
            "android.permission.BLUETOOTH_SCAN",
            "android.permission.BLUETOOTH_CONNECT",
            "android.permission.BLUETOOTH_ADVERTISE",
        ]
    } else {
        &[]
    }
}

#[cfg(any(test, target_os = "android"))]
pub(crate) fn scan_permissions(sdk: u32) -> &'static [&'static str] {
    if sdk >= 31 { &[] } else { &[FINE_LOCATION] }
}

#[cfg(target_os = "android")]
pub(crate) mod system {
    use std::time::Duration;

    use nsh::permissions::{self, Permission};
    use nsh_permissions::Status;

    use crate::error::{BluetoothError, ErrorKind};

    const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

    pub(crate) fn sdk() -> u32 {
        let mut value = [0u8; libc::PROP_VALUE_MAX as usize];
        // SAFETY: the buffer holds PROP_VALUE_MAX bytes, the most this call writes.
        let length = unsafe {
            libc::__system_property_get(c"ro.build.version.sdk".as_ptr(), value.as_mut_ptr().cast())
        };
        std::str::from_utf8(&value[..length.max(0) as usize])
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(31)
    }

    pub(crate) fn status(names: &[&str]) -> Result<Status, BluetoothError> {
        permissions::states(names)
            .map(|states| combined(&states))
            .map_err(|_| BluetoothError::new(ErrorKind::Backend))
    }

    pub(crate) async fn request(names: &[&str]) -> Result<Status, BluetoothError> {
        if names.is_empty() {
            return Ok(Status::Granted);
        }
        tokio::time::timeout(PROMPT_TIMEOUT, permissions::request(names))
            .await
            .map_err(|_| BluetoothError::new(ErrorKind::Timeout))?
            .map(|states| combined(&states))
            .map_err(|_| BluetoothError::new(ErrorKind::Backend))
    }

    fn combined(states: &[Permission]) -> Status {
        if states.iter().all(|state| *state == Permission::Granted) {
            Status::Granted
        } else if states.contains(&Permission::Undeclared) {
            Status::Restricted
        } else if states.contains(&Permission::Denied) {
            Status::PermanentlyDenied
        } else {
            Status::Denied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_12_asks_for_the_bluetooth_permissions_and_no_location() {
        assert_eq!(bluetooth_permissions(31).len(), 3);
        assert!(scan_permissions(31).is_empty());
    }

    #[test]
    fn android_11_asks_for_location_only_to_scan() {
        assert!(bluetooth_permissions(30).is_empty());
        assert_eq!(scan_permissions(30), [FINE_LOCATION]);
    }
}
