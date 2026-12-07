use oca_types::{OcaNotificationDeliveryMode, OcaTimeDeliveryMechanism};

#[test]
fn time_delivery_wire_value_ten_stays_reserved() {
    // The published AES70-OCC Time Source Datatypes reserve 10 in this enum.
    assert!(OcaTimeDeliveryMechanism::try_from(10).is_err());
    assert_eq!(
        OcaTimeDeliveryMechanism::try_from(11),
        Ok(OcaTimeDeliveryMechanism::Aes11)
    );
    assert_eq!(
        OcaTimeDeliveryMechanism::try_from(17),
        Ok(OcaTimeDeliveryMechanism::Inrss)
    );
}

#[test]
fn notification_mode_aliases_keep_the_aes70_2018_wire_values() {
    assert_eq!(
        OcaNotificationDeliveryMode::RELIABLE,
        OcaNotificationDeliveryMode::Normal
    );
    assert_eq!(
        OcaNotificationDeliveryMode::FAST,
        OcaNotificationDeliveryMode::Lightweight
    );
}
