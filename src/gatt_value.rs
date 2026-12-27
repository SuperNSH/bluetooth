pub(crate) const CCCD: &str = "00002902-0000-1000-8000-00805f9b34fb";

#[cfg(any(
    test,
    target_vendor = "apple",
    target_os = "windows",
    target_os = "linux"
))]
pub(crate) fn is_automatic_descriptor(uuid: &str) -> bool {
    uuid == CCCD || uuid == "00002900-0000-1000-8000-00805f9b34fb"
}

#[cfg(any(
    test,
    target_vendor = "apple",
    target_os = "windows",
    target_os = "linux"
))]
pub(crate) fn write_at(value: &mut Vec<u8>, offset: usize, data: &[u8]) -> bool {
    if offset > value.len() {
        return false;
    }
    value.truncate(offset);
    value.extend_from_slice(data);
    true
}

pub(crate) fn manufacturer_data(company_id: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = company_id.to_le_bytes().to_vec();
    bytes.extend_from_slice(data);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shorter_write_drops_the_old_tail() {
        let mut value = b"hello".to_vec();
        assert!(write_at(&mut value, 0, b"hi"));
        assert_eq!(value, b"hi");
    }

    #[test]
    fn a_long_write_appends_at_its_offset() {
        let mut value = b"old value".to_vec();
        assert!(write_at(&mut value, 0, b"abc"));
        assert!(write_at(&mut value, 3, b"def"));
        assert_eq!(value, b"abcdef");
    }

    #[test]
    fn a_write_past_the_end_is_refused() {
        let mut value = b"ab".to_vec();
        assert!(!write_at(&mut value, 3, b"x"));
        assert_eq!(value, b"ab");
    }

    #[test]
    fn the_stack_makes_the_subscription_and_extended_property_descriptors() {
        assert!(is_automatic_descriptor(CCCD));
        assert!(is_automatic_descriptor(
            "00002900-0000-1000-8000-00805f9b34fb"
        ));
        assert!(!is_automatic_descriptor(
            "00002901-0000-1000-8000-00805f9b34fb"
        ));
    }

    #[test]
    fn manufacturer_data_starts_with_the_company_id() {
        assert_eq!(manufacturer_data(0x004C, &[2, 21]), vec![0x4C, 0x00, 2, 21]);
    }
}
