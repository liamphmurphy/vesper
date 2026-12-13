use super::*;

fn limits() -> IvHostLimits {
    IvHostLimits {
        host_cpu_count: 10,
        host_memory_mib: 32 * 1024,
        min_cpu_count: 1,
        max_cpu_count: 64,
        min_memory_mib: 128,
        max_memory_mib: 1024 * 1024,
    }
}

fn new_cfg(os: IvGuestOs, iso: Option<&str>) -> IvMachineConfig {
    iv_new_machine_config(
        IvNewMachineRequest {
            id: "8C1D2E3F-AAAA-4BBB-8CCC-0123456789AB".into(),
            name: String::new(),
            guest_os: os,
            installer_path: iso.map(str::to_string),
            mac_seed: vec![0xFF, 0x11, 0x22, 0x33, 0x44, 0x55],
            created_at_ms: 1_700_000_000_000,
        },
        limits(),
    )
}

#[test]
fn new_linux_vm_gets_sized_defaults_and_installer_name() {
    let cfg = new_cfg(
        IvGuestOs::Linux,
        Some("/Users/me/Downloads/ubuntu-24.04.1-live-server-arm64.iso"),
    );
    assert_eq!(cfg.name, "Ubuntu 24.04.1");
    assert_eq!(cfg.cpu_count, 4);
    assert_eq!(cfg.memory_mib, 4096);
    assert_eq!(cfg.disk_gib, 64);
    assert!(cfg.installer_attached);
    assert_eq!(cfg.mac_address, "fe:11:22:33:44:55");
    assert!(cfg.clipboard_sharing && cfg.capture_on_click && cfg.capture_system_keys);
    assert_eq!(cfg.release_shortcut, IvReleaseShortcut::default());
    assert!(iv_validate_config(cfg, limits(), None).is_empty());
}

#[test]
fn small_host_shrinks_defaults() {
    let small = IvHostLimits {
        host_cpu_count: 2,
        host_memory_mib: 8 * 1024,
        ..limits()
    };
    let cfg = iv_new_machine_config(
        IvNewMachineRequest {
            id: "x".into(),
            name: "Win".into(),
            guest_os: IvGuestOs::Windows,
            installer_path: None,
            mac_seed: vec![1, 2, 3, 4, 5, 6],
            created_at_ms: 0,
        },
        small,
    );
    assert_eq!(cfg.cpu_count, 1);
    assert_eq!(cfg.memory_mib, 4096);
    assert!(!cfg.installer_attached);
}

#[test]
fn mac_address_is_locally_administered_unicast() {
    let mac = iv_mac_address_from_seed(vec![0x01, 0, 0, 0, 0, 0xab]);
    assert_eq!(mac, "02:00:00:00:00:ab");
    // Short seeds are zero padded.
    assert_eq!(iv_mac_address_from_seed(vec![]), "02:00:00:00:00:00");
}

#[test]
fn validation_flags_blocking_and_warning_issues() {
    let mut cfg = new_cfg(
        IvGuestOs::Windows,
        Some("/isos/Win11_24H2_English_Arm64.iso"),
    );
    cfg.name = "  ".into();
    cfg.cpu_count = 99;
    cfg.memory_mib = 31 * 1024;
    cfg.disk_gib = 40;
    cfg.release_shortcut = IvReleaseShortcut {
        control: false,
        option: false,
        command: false,
        shift: false,
        key_code: Some(5),
        key_label: Some("g".into()),
    };
    cfg.port_forwards = vec![
        IvPortForward {
            host_port: 2222,
            guest_port: 22,
        },
        IvPortForward {
            host_port: 2222,
            guest_port: 23,
        },
    ];
    let issues = iv_validate_config(cfg, limits(), Some(64));
    let blocking: Vec<&str> = issues
        .iter()
        .filter(|i| i.blocking)
        .map(|i| i.field.as_str())
        .collect();
    for field in [
        "name",
        "cpu_count",
        "memory_mib",
        "disk_gib",
        "release_shortcut",
        "port_forwards",
    ] {
        assert!(
            blocking.contains(&field),
            "missing blocking {field}: {issues:?}"
        );
    }
    // The TPM note is a warning, not a blocker.
    assert!(
        issues
            .iter()
            .any(|i| !i.blocking && i.field == "installer_path" && i.message.contains("TPM"))
    );
}

#[test]
fn attached_installer_requires_absolute_path() {
    let mut cfg = new_cfg(IvGuestOs::Linux, None);
    cfg.installer_attached = true;
    let issues = iv_validate_config(cfg.clone(), limits(), None);
    assert!(
        issues
            .iter()
            .any(|i| i.field == "installer_path" && i.blocking)
    );
    cfg.installer_path = Some("relative.iso".into());
    let issues = iv_validate_config(cfg, limits(), None);
    assert!(issues.iter().any(|i| i.message.contains("absolute")));
}

#[test]
fn normalize_clamps_and_dedupes() {
    let mut cfg = new_cfg(IvGuestOs::Linux, None);
    cfg.cpu_count = 0;
    cfg.memory_mib = 10;
    cfg.disk_gib = 1;
    cfg.display_width = 1923;
    cfg.display_height = 99_999;
    cfg.installer_path = Some("   ".into());
    cfg.installer_attached = true;
    cfg.mac_address = "A:B:C:D:E:F".into();
    cfg.shared_folders = vec![
        IvSharedFolder {
            name: String::new(),
            host_path: "/Users/me/My Projects/".into(),
            read_only: false,
        },
        IvSharedFolder {
            name: "My Projects".into(),
            host_path: "/tmp/x".into(),
            read_only: true,
        },
        IvSharedFolder {
            name: "skip".into(),
            host_path: "  ".into(),
            read_only: false,
        },
    ];
    cfg.port_forwards = vec![
        IvPortForward {
            host_port: 8080,
            guest_port: 80,
        },
        IvPortForward {
            host_port: 8080,
            guest_port: 81,
        },
        IvPortForward {
            host_port: 0,
            guest_port: 81,
        },
    ];
    let n = iv_normalize_config(cfg, limits());
    assert_eq!(n.cpu_count, 1);
    assert_eq!(n.memory_mib, 1024);
    assert_eq!(n.disk_gib, 8);
    assert_eq!(n.display_width, 1920);
    assert_eq!(n.display_height, 3384);
    assert_eq!(n.installer_path, None);
    assert!(!n.installer_attached);
    assert_eq!(n.mac_address, "0a:0b:0c:0d:0e:0f");
    let names: Vec<&str> = n.shared_folders.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["My-Projects", "My-Projects-2"]);
    assert_eq!(n.port_forwards.len(), 1);
}

#[test]
fn config_round_trips_and_fills_defaults() {
    let cfg = new_cfg(
        IvGuestOs::Linux,
        Some("/isos/debian-12.8.0-arm64-netinst.iso"),
    );
    let json = iv_encode_config(cfg.clone());
    assert_eq!(iv_decode_config(json).unwrap(), cfg);

    // A minimal older file still loads, with defaults filled in.
    let minimal = r#"{"id":"abc","name":"Old","cpu_count":2,"memory_mib":2048,"disk_gib":20,"mac_address":"02:00:00:00:00:01"}"#;
    let old = iv_decode_config(minimal.into()).unwrap();
    assert_eq!(old.schema_version, IV_CONFIG_SCHEMA_VERSION);
    assert!(old.network_enabled && old.auto_resize_display && old.clipboard_sharing);
    assert_eq!(old.display_scaling, IvDisplayScaling::Retina);
    assert_eq!(old.release_shortcut, IvReleaseShortcut::default());

    let newer = minimal.replace(r#""id""#, r#""schema_version":99,"id""#);
    assert!(iv_decode_config(newer).is_err());
    assert!(iv_decode_config("not json".into()).is_err());
    assert!(iv_decode_config(minimal.replace("abc", " ")).is_err());
}

#[test]
fn bundle_and_snapshot_paths() {
    let p = iv_bundle_paths("/lib/VMs/".into(), "ab/../cd".into());
    assert_eq!(p.bundle_dir, "/lib/VMs/abcd.vesper-vm");
    assert_eq!(p.disk, "/lib/VMs/abcd.vesper-vm/disk.img");
    assert_eq!(p.snapshots_dir, "/lib/VMs/abcd.vesper-vm/snapshots");
    let s = iv_snapshot_paths(p.bundle_dir.clone(), "s-1".into());
    assert_eq!(s.dir, "/lib/VMs/abcd.vesper-vm/snapshots/s-1");
    assert!(s.machine_state.ends_with("/s-1/machine-state.vzvmsave"));
    assert!(iv_is_bundle_dir_name("abcd.vesper-vm".into()));
    assert!(!iv_is_bundle_dir_name(".vesper-vm".into()));
    assert!(!iv_is_bundle_dir_name("abcd".into()));
}

#[test]
fn next_snapshot_name_skips_taken() {
    let snap = |name: &str| IvSnapshot {
        id: name.into(),
        name: name.into(),
        created_at_ms: 0,
        live: false,
    };
    assert_eq!(iv_next_snapshot_name(vec![]), "Snapshot 1");
    assert_eq!(
        iv_next_snapshot_name(vec![snap("before update"), snap("snapshot 2")]),
        "Snapshot 3"
    );
}

#[test]
fn display_size_follows_scaling_mode() {
    let retina = iv_display_size(1440.0, 900.0, 2.0, IvDisplayScaling::Retina);
    assert_eq!((retina.width_px, retina.height_px), (2880, 1800));
    assert_eq!(retina.pixels_per_inch, 220);

    let standard = iv_display_size(1440.0, 900.0, 2.0, IvDisplayScaling::Standard);
    assert_eq!((standard.width_px, standard.height_px), (1440, 900));
    assert_eq!(standard.pixels_per_inch, 110);

    // Odd sizes snap to aligned pixels; tiny and huge sizes clamp.
    let odd = iv_display_size(1001.7, 701.3, 1.0, IvDisplayScaling::Retina);
    assert_eq!((odd.width_px, odd.height_px), (1000, 700));
    let tiny = iv_display_size(10.0, f64::NAN, 2.0, IvDisplayScaling::Retina);
    assert_eq!((tiny.width_px, tiny.height_px), (640, 480));
    let huge = iv_display_size(9000.0, 9000.0, 2.0, IvDisplayScaling::Retina);
    assert_eq!((huge.width_px, huge.height_px), (6016, 3384));
}

#[test]
fn release_shortcut_labels_and_rules() {
    assert_eq!(
        iv_release_shortcut_label(IvReleaseShortcut::default()),
        "⌃⌥"
    );
    let with_key = IvReleaseShortcut {
        control: true,
        option: false,
        command: true,
        shift: true,
        key_code: Some(5),
        key_label: Some("g".into()),
    };
    assert_eq!(iv_release_shortcut_label(with_key.clone()), "⌃⇧⌘G");
    assert!(iv_validate_release_shortcut(with_key).is_empty());
    assert!(iv_validate_release_shortcut(IvReleaseShortcut::default()).is_empty());

    let lone = IvReleaseShortcut {
        option: false,
        ..IvReleaseShortcut::default()
    };
    assert!(iv_validate_release_shortcut(lone)[0].blocking);

    let shift_key = IvReleaseShortcut {
        control: false,
        option: false,
        shift: true,
        key_code: Some(0),
        key_label: Some("a".into()),
        ..IvReleaseShortcut::default()
    };
    assert!(iv_validate_release_shortcut(shift_key)[0].blocking);

    let cmd_key = IvReleaseShortcut {
        control: false,
        option: false,
        command: true,
        key_code: Some(53),
        key_label: Some("esc".into()),
        ..IvReleaseShortcut::default()
    };
    let issues = iv_validate_release_shortcut(cmd_key);
    assert_eq!(issues.len(), 1);
    assert!(!issues[0].blocking);
}

#[test]
fn guest_ip_comes_from_newest_matching_lease() {
    let leases = "{\n\tname=old\n\tip_address=192.168.64.2\n\thw_address=1,fe:11:22:33:44:5\n\tidentifier=1,fe:11:22:33:44:5\n\tlease=0x65000000\n}\n{\n\tname=ubuntu\n\tip_address=192.168.64.7\n\thw_address=1,fe:11:22:33:44:5\n\tlease=0x66000000\n}\n{\n\tname=other\n\tip_address=192.168.64.9\n\thw_address=1,2:0:0:0:0:1\n\tlease=0x67000000\n}\n";
    assert_eq!(
        iv_guest_ip_from_leases(leases.into(), "FE:11:22:33:44:05".into()).as_deref(),
        Some("192.168.64.7")
    );
    assert_eq!(
        iv_guest_ip_from_leases(leases.into(), "02:00:00:00:00:99".into()),
        None
    );
    assert_eq!(
        iv_guest_ip_from_leases(leases.into(), "nonsense".into()),
        None
    );
}

#[test]
fn installer_inspection() {
    let ubuntu = iv_inspect_installer("/d/ubuntu-24.04.1-desktop-arm64.iso".into());
    assert_eq!(ubuntu.guest_os, IvGuestOs::Linux);
    assert_eq!(ubuntu.arch, IvIsoArch::Arm64);
    assert_eq!(ubuntu.suggested_name, "Ubuntu 24.04.1");
    assert!(ubuntu.warnings.is_empty());

    let fedora = iv_inspect_installer("/d/Fedora-Workstation-Live-aarch64-41-1.4.iso".into());
    assert_eq!(fedora.suggested_name, "Fedora 41");
    assert_eq!(fedora.arch, IvIsoArch::Arm64);

    let x86 = iv_inspect_installer("/d/debian-12.8.0-amd64-netinst.iso".into());
    assert_eq!(x86.arch, IvIsoArch::X86_64);
    assert!(x86.warnings.iter().any(|w| w.contains("x86-64")));

    let win = iv_inspect_installer("/d/Win11_24H2_English_Arm64.iso".into());
    assert_eq!(win.guest_os, IvGuestOs::Windows);
    assert_eq!(win.suggested_name, "Windows 11");
    assert!(win.warnings.iter().any(|w| w.contains("TPM")));

    let other = iv_inspect_installer("/d/FreeBSD-14.1-RELEASE-arm64-aarch64-disc1.iso".into());
    assert_eq!(other.guest_os, IvGuestOs::Other);
    assert_eq!(
        other.suggested_name,
        "FreeBSD-14.1-RELEASE-arm64-aarch64-disc1"
    );

    let odd = iv_inspect_installer("/d/installer.qcow2".into());
    assert!(odd.warnings.iter().any(|w| w.contains(".iso")));
}
