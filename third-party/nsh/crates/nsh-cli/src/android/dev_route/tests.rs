use super::{Cleartext, DevRoute, is_droidsim_prop};

#[test]
fn only_android_emulator_tests_reach_host_loopback_directly() {
    let route = DevRoute::for_test_device("emulator-5580", false);
    assert_eq!(route, DevRoute::Emulator);
    assert_eq!(route.host(), "10.0.2.2");
    let xml = route.network_security_config();
    assert!(
        xml.contains(r#"<base-config cleartextTrafficPermitted="false" />"#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"<domain-config cleartextTrafficPermitted="true">"#),
        "{xml}"
    );
    assert!(xml.contains("<domain>127.0.0.1</domain>"), "{xml}");
    assert!(xml.contains("<domain>10.0.2.2</domain>"), "{xml}");
    assert_eq!(xml.matches("<domain>").count(), 2, "{xml}");

    for serial in [
        "R5CR00000AA",
        "127.0.0.1:5555",
        "emulator-shop",
        "emulator-0",
        "emulator-+5580",
    ] {
        let route = DevRoute::for_test_device(serial, false);
        assert_eq!(route, DevRoute::Reverse, "{serial}");
        assert_eq!(route.host(), "127.0.0.1");
    }
}

#[test]
fn host_loopback_devices_use_loopback_without_adb_reverse() {
    assert_eq!(DevRoute::for_run_device(false), DevRoute::Reverse);
    assert_eq!(DevRoute::for_run_device(true), DevRoute::HostLoopback);

    for serial in ["emulator-5554", "127.0.0.1:5555", "R5CR00000AA"] {
        let route = DevRoute::for_test_device(serial, true);
        assert_eq!(route, DevRoute::HostLoopback, "{serial}");
        assert_eq!(route.host(), "127.0.0.1");
        assert_eq!(Cleartext::Dev(route).stamp(), "loopback");
        let xml = route.network_security_config();
        assert!(xml.contains("<domain>127.0.0.1</domain>"), "{xml}");
        assert!(!xml.contains("<domain>10.0.2.2</domain>"), "{xml}");
        assert_eq!(xml.matches("<domain>").count(), 1, "{xml}");
    }

    assert!(is_droidsim_prop("1\n"));
    assert!(is_droidsim_prop("1\r\n"));
    assert!(!is_droidsim_prop(""));
    assert!(!is_droidsim_prop("0\n"));
}
